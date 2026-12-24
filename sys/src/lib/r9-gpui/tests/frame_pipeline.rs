//! P5 explicit Layout -> Prepaint -> Paint pipeline tests.
//!
//! All tests are host-only: software presenter pixels are compared against the
//! full-scene oracle; no physical GPU/display hardware is exercised or claimed.

mod full_scene_oracle;
mod mali_support;
mod support;

use std::cell::Cell;
use std::rc::Rc;

use r9_draw::{Color, Point, Rectangle};
use r9_font::UiFont;
use r9_gpui::atlas::{AtlasKind, AtlasRect, AtlasTile, GlyphAtlas, SharedGlyphAtlas};
use r9_gpui::composition::{CursorImage, FrameTicket, SoftwareCursor, SweepOverlay};
use r9_gpui::frame::{
    FrameError, FrameLayout, FrameLayoutSource, FramePhase, FramePipelineError, LayoutContent,
    LayoutHitbox, LayoutLayer, LayoutText, Paint, Prepaint,
};
use r9_gpui::presenter::{PresenterCapabilities, PresenterError};
use r9_gpui::scene::{MonochromeSprite, Quad, Scene, ScenePrimitive};
use r9_gpui::text::TextPainter;
use r9_gpui::{
    FramePipeline, Presentation, PresentedFrame, ScenePresenter, SoftwareScenePresenter,
};

use full_scene_oracle::{TestSurface, assert_frames_eq, render_scene};

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 64, 48);

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn quad(bounds: Rectangle, color: Color) -> ScenePrimitive {
    ScenePrimitive::Quad(Quad::new(bounds, color))
}

fn clip_chain(rects: &[Rectangle]) -> Option<Rectangle> {
    let mut iter = rects.iter().map(|rect| rect.canonical());
    let mut acc = iter.next()?;
    if acc.is_empty() {
        return None;
    }
    for rect in iter {
        acc = acc.intersect(rect)?;
    }
    Some(acc)
}

struct CountingPresenter {
    inner: SoftwareScenePresenter,
    renders: u64,
    rendered: Vec<Scene>,
}

impl CountingPresenter {
    fn new(surface: Rc<TestSurface>, width: u32, height: u32) -> Self {
        Self {
            inner: SoftwareScenePresenter::new(surface, width, height),
            renders: 0,
            rendered: Vec::new(),
        }
    }
}

impl ScenePresenter for CountingPresenter {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.inner.resize(width, height)
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.renders += 1;
        self.rendered.push(scene.clone());
        self.inner.render(scene)
    }

    fn uses_gpu(&self) -> bool {
        self.inner.uses_gpu()
    }

    fn capabilities(&self) -> PresenterCapabilities {
        self.inner.capabilities()
    }
}

// ---------------------------------------------------------------------------
// Layout phase
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RetainedWindow {
    id: u32,
    rect: Rectangle,
    clip: Rectangle,
    color: Color,
    title: String,
}

struct RetainedDesktop {
    backdrop: Color,
    windows: Vec<RetainedWindow>,
}

impl FrameLayoutSource for RetainedDesktop {
    fn layout_frame(&self, screen: Rectangle) -> FrameLayout {
        let mut layout = FrameLayout::new(screen).with_background(self.backdrop);
        for (index, window) in self.windows.iter().enumerate() {
            let mut layer = LayoutLayer::new(100 + window.id, window.rect)
                .with_clip(window.clip)
                .with_revision(index as u64 + 1);
            layer.push_primitive(quad(window.rect, window.color));
            layer.push_text(LayoutText::in_rect(
                window.title.clone(),
                window.rect,
                window.rect,
                Color::WHITE,
                1,
                2,
            ));
            layer.push_hitbox(LayoutHitbox::new(window.id, window.rect));
            layout.push_layer(layer);
        }
        let cursor = SoftwareCursor::new(
            CursorImage::solid(4, 4, [255, 255, 255, 255]),
            Point::new(50, 38),
            screen,
        )
        .with_tile(Some(AtlasTile {
            kind: AtlasKind::Polychrome,
            rect: AtlasRect::new(4, 4, 4, 4),
            image: 2,
        }));
        layout.with_cursor(cursor).with_sweep(SweepOverlay::new(rect(4, 4, 20, 16), 1, Color::RED))
    }
}

#[test]
fn layout_outputs_complete_geometry_stacking_and_clips() {
    let backdrop = Color::rgba(12, 18, 24, 255);
    let desktop = RetainedDesktop {
        backdrop,
        windows: vec![
            RetainedWindow {
                id: 1,
                rect: rect(4, 4, 40, 32),
                clip: rect(0, 0, 64, 48),
                color: Color::RED,
                title: "first".into(),
            },
            RetainedWindow {
                id: 2,
                rect: rect(20, 12, 60, 44),
                clip: rect(20, 12, 56, 44),
                color: Color::BLUE,
                title: "second".into(),
            },
            RetainedWindow {
                id: 3,
                rect: rect(56, 20, 80, 50),
                clip: rect(56, 20, 80, 50),
                color: Color::GREEN,
                title: "off".into(),
            },
        ],
    };

    let layout = desktop.layout_frame(SCREEN);
    assert_eq!(layout.screen, SCREEN);
    assert_eq!(layout.background, backdrop);
    assert_eq!(layout.layers.len(), 3);
    let ids: Vec<u32> = layout.layers.iter().map(|layer| layer.id).collect();
    assert_eq!(ids, vec![101, 102, 103], "layers preserve back-to-front order");
    assert_eq!(layout.layers[0].bounds, rect(4, 4, 40, 32));
    assert_eq!(layout.layers[0].clip, rect(0, 0, 64, 48));
    assert_eq!(layout.layers[1].bounds, rect(20, 12, 60, 44));
    assert_eq!(layout.layers[1].clip, rect(20, 12, 56, 44));
    assert_eq!(layout.layers[0].opacity, 1.0);
    assert_eq!(layout.layers[0].revision, 1);
    assert_eq!(layout.layers[1].revision, 2);
    assert_eq!(layout.layers[0].content.len(), 2, "primitive + text content metadata retained");
    assert!(matches!(layout.layers[0].content[1], LayoutContent::Text(_)));
    assert_eq!(layout.layers[0].hitboxes[0].id, 1);
    // Layers 0 and 1 overlap across (20..40, 12..32); layer 2 extends past screen.
    assert!(layout.layers[0].bounds.intersect(layout.layers[1].bounds).is_some());
    assert!(!SCREEN.contains_rect(layout.layers[2].bounds));

    let sweep = layout.sweep.as_ref().expect("sweep geometry retained");
    assert_eq!(sweep.rect, rect(4, 4, 20, 16));
    assert_eq!(sweep.thickness, 1);
    let cursor = layout.cursor.as_ref().expect("cursor geometry retained");
    assert_eq!(cursor.position, Point::new(50, 38));
    assert!(cursor.tile.is_some());

    // Layout alone does not paint anything; prepaint consumes it into a complete scene.
    let (painter, _atlas) = text_painter();
    let frame =
        Prepaint::new(&layout).with_text_painter(&painter).build().expect("prepaint layout");
    assert_eq!(frame.scene().bounds, SCREEN);
    assert_eq!(frame.sweep_strips().len(), 4);
    assert_eq!(frame.stats().sweep_primitives, 4);
    assert_eq!(frame.stats().cursor_primitives, 1);
    assert!(frame.cursor().is_some());
}

// ---------------------------------------------------------------------------
// Prepaint phase: clips, hitboxes, text/atlas bookkeeping
// ---------------------------------------------------------------------------

fn text_layout() -> FrameLayout {
    let mut layout = FrameLayout::new(SCREEN).with_background(Color::rgba(10, 20, 30, 255));

    let mut window = LayoutLayer::new(7, rect(4, 4, 52, 44)).with_clip(rect(4, 4, 52, 44));
    window
        .push_primitive(quad(rect(-8, -8, 30, 20), Color::RED))
        .push_primitive(quad(rect(20, 10, 80, 60), Color::BLUE))
        .push_text(LayoutText::at("Hi", 6, 28, rect(4, 4, 32, 44), Color::WHITE, 1));
    window
        .push_hitbox(LayoutHitbox::new(11, rect(0, 0, 80, 80)))
        .push_hitbox(LayoutHitbox::new(12, rect(40, 30, 90, 90)))
        .push_hitbox(LayoutHitbox::new(13, rect(60, 40, 70, 46)));
    layout.push_layer(window);

    let mut faded = LayoutLayer::new(9, rect(0, 0, 10, 10)).with_opacity(0.5);
    faded.push_primitive(quad(rect(0, 0, 10, 10), Color::rgba(200, 100, 50, 200)));
    layout.push_layer(faded);

    let mut edge = LayoutLayer::new(8, rect(60, 4, 80, 20));
    edge.push_primitive(quad(rect(60, 4, 80, 20), Color::GREEN));
    edge.push_hitbox(LayoutHitbox::new(14, rect(60, 4, 80, 20)));
    layout.push_layer(edge);

    layout
}

fn text_painter() -> (TextPainter, SharedGlyphAtlas) {
    let atlas = GlyphAtlas::shared_with_size(1, 2, 256, 256);
    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    let painter = TextPainter::with_shared_atlas_and_font(atlas.clone(), font);
    (painter, atlas)
}

#[test]
fn prepaint_clips_hitboxes_and_tracks_shared_atlas_text() {
    let layout = text_layout();
    let (painter, atlas) = text_painter();

    // Missing text painter is an explicit prepaint error, not silent text loss.
    assert_eq!(
        Prepaint::new(&layout).build().err(),
        Some(FrameError::MissingTextPainter { layer: 7 })
    );

    let frame = Prepaint::new(&layout).with_text_painter(&painter).build().expect("prepaint");
    assert_eq!(frame.scene().bounds, SCREEN);
    assert_eq!(frame.scene().background, Color::rgba(10, 20, 30, 255));
    assert_eq!(painter.visible_text().lines().collect::<Vec<_>>(), vec!["Hi"]);

    let primitives = frame.scene().primitives();
    // Back-to-front: layer 7 red, blue, text glyphs; layer 9 faded; layer 8 edge.
    let first = match &primitives[0] {
        ScenePrimitive::Quad(quad) => quad,
        other => panic!("expected first primitive quad, got {other:?}"),
    };
    assert_eq!(first.background, Color::RED);
    assert_eq!(first.bounds, rect(-8, -8, 30, 20));
    assert_eq!(first.clip, rect(4, 4, 30, 20), "bounds ∩ layer clip ∩ screen");

    let second = match &primitives[1] {
        ScenePrimitive::Quad(quad) => quad,
        other => panic!("expected second primitive quad, got {other:?}"),
    };
    assert_eq!(second.background, Color::BLUE);
    assert_eq!(second.bounds, rect(20, 10, 80, 60));
    assert_eq!(second.clip, rect(20, 10, 52, 44));

    let mut glyph_sprites = 0usize;
    for primitive in &primitives[2..] {
        if let ScenePrimitive::MonochromeSprite(sprite) = primitive {
            glyph_sprites += 1;
            assert_eq!(sprite.tile.kind, AtlasKind::Monochrome);
            assert!(!sprite.mask.is_empty(), "glyph sprite has coverage mask");
            assert!(sprite.mask.iter().any(|&byte| byte != 0), "glyph mask is blank");
            let expected_clip =
                clip_chain(&[sprite.bounds, rect(4, 4, 32, 44), rect(4, 4, 52, 44), SCREEN])
                    .expect("glyph visible");
            assert_eq!(sprite.clip, expected_clip, "glyph effective clip honors every clip");
            assert_eq!(
                sprite.mask.len(),
                (sprite.tile.rect.width * sprite.tile.rect.height) as usize,
                "mask matches tile dimensions"
            );
        }
    }
    assert_eq!(glyph_sprites, 2, "two visible glyphs for \"Hi\"");

    let faded = primitives
        .iter()
        .find_map(|primitive| match primitive {
            ScenePrimitive::Quad(quad) if quad.bounds == rect(0, 0, 10, 10) => Some(quad),
            _ => None,
        })
        .expect("faded layer quad present");
    assert_eq!(faded.background, Color::rgba(200, 100, 50, 100), "layer opacity scales alpha");

    let edge = primitives
        .iter()
        .find_map(|primitive| match primitive {
            ScenePrimitive::Quad(quad) if quad.bounds == rect(60, 4, 80, 20) => Some(quad),
            _ => None,
        })
        .expect("edge layer quad present");
    assert_eq!(edge.clip, rect(60, 4, 64, 20), "screen bounds clip edge layer");

    // Hitboxes: layer bounds/clip/screen clipping, fully clipped hitbox dropped.
    let hitboxes = frame.hitboxes();
    assert_eq!(hitboxes.len(), 3);
    assert_eq!(hitboxes[0].id, 11);
    assert_eq!(hitboxes[0].layer, 7);
    assert_eq!(hitboxes[0].bounds, rect(0, 0, 80, 80));
    assert_eq!(hitboxes[0].effective_clip, rect(4, 4, 52, 44));
    assert_eq!(hitboxes[1].id, 12);
    assert_eq!(hitboxes[1].effective_clip, rect(40, 30, 52, 44));
    assert_eq!(hitboxes[2].id, 14);
    assert_eq!(hitboxes[2].layer, 8);
    assert_eq!(hitboxes[2].effective_clip, rect(60, 4, 64, 20));
    assert!(frame.hitboxes().iter().all(|hitbox| hitbox.id != 13));
    assert_eq!(frame.hit_test(10, 10).map(|hitbox| hitbox.id), Some(11));
    assert_eq!(frame.hit_test(45, 35).map(|hitbox| hitbox.id), Some(12));
    assert_eq!(frame.hit_test(62, 10).map(|hitbox| hitbox.id), Some(14));
    assert_eq!(frame.hit_test(55, 35), None, "outside clipped hitbox region");
    assert_eq!(frame.hit_test(65, 10), None, "outside screen");

    // Atlas upload tracking: new glyph tiles are recorded without stealing
    // uploads from presenters that drain the shared atlas.
    let uploads = frame.atlas_uploads();
    assert_eq!(frame.atlas_upload_count(), 2);
    assert_eq_uploads_match_glyphs(uploads, primitives, &frame);
    assert_eq!(atlas.borrow().pending_len(), 2, "prepaint tracks but does not drain");
    let stats = frame.stats();
    assert_eq!(stats.text_items, 1);
    assert_eq!(stats.text_glyphs, 2);
    assert_eq!(stats.hitboxes, 3);
    assert_eq!(stats.atlas_uploads, 2);
    assert_eq!(stats.layers, 3);
    assert_eq!(stats.layers_culled, 0);

    // Presenter/consumer drains uploads; a repeated prepaint reuses cached
    // glyphs and queues no new atlas uploads.
    let _ = atlas.borrow_mut().take_uploads();
    let repeated = Prepaint::new(&layout).with_text_painter(&painter).build().expect("repeat");
    assert_eq!(repeated.atlas_upload_count(), 0);
    assert_eq!(repeated.stats().atlas_uploads, 0);
    assert_eq!(repeated.stats().text_glyphs, 2);
    assert_eq!(repeated.hitboxes(), frame.hitboxes());

    // New text content queues new upload records in the next prepaint.
    let mut next_layout = layout.clone();
    if let LayoutContent::Text(text) = &mut next_layout.layers[0].content[2] {
        text.text = "Z".into();
    }
    let next = Prepaint::new(&next_layout).with_text_painter(&painter).build().expect("next");
    assert_eq!(next.atlas_upload_count(), 1);
    let upload = &next.atlas_uploads()[0];
    assert_eq!(upload.kind, AtlasKind::Monochrome);
    let glyph = next
        .scene()
        .primitives()
        .iter()
        .find_map(|primitive| match primitive {
            ScenePrimitive::MonochromeSprite(sprite) => Some(sprite),
            _ => None,
        })
        .expect("new glyph sprite");
    assert_eq!(upload.rect, glyph.tile.rect);
    assert_eq!(upload.bytes, glyph.mask);
}

fn assert_eq_uploads_match_glyphs(
    uploads: &[r9_gpui::atlas::AtlasUpload],
    primitives: &[ScenePrimitive],
    frame: &r9_gpui::frame::PrepaintFrame,
) {
    assert_eq!(uploads.len(), frame.atlas_upload_count());
    let sprites: Vec<&MonochromeSprite> = primitives
        .iter()
        .filter_map(|primitive| match primitive {
            ScenePrimitive::MonochromeSprite(sprite) => Some(sprite),
            _ => None,
        })
        .collect();
    for upload in uploads {
        let matching = sprites
            .iter()
            .find(|sprite| sprite.tile.rect == upload.rect)
            .expect("upload rect matches an emitted glyph tile");
        assert_eq!(upload.image, matching.tile.image);
        assert_eq!(upload.kind, matching.tile.kind);
        assert_eq!(upload.bytes, matching.mask, "upload bytes match glyph coverage");
    }
}

// ---------------------------------------------------------------------------
// Paint phase: full-scene correctness and oracle equality
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RetainedState {
    background: Color,
    show_primary: bool,
    show_secondary: bool,
    show_clipped: bool,
    shift: i32,
}

impl RetainedState {
    fn fresh_scene(&self) -> Scene {
        Prepaint::new(&self.layout_frame(SCREEN)).build().expect("fresh prepaint").into_scene()
    }
}

impl FrameLayoutSource for RetainedState {
    fn layout_frame(&self, screen: Rectangle) -> FrameLayout {
        let mut layout = FrameLayout::new(screen).with_background(self.background);
        let mut base = LayoutLayer::new(1, rect(0, 0, 64, 48)).with_clip(rect(0, 0, 64, 48));
        if self.show_primary {
            base.push_primitive(quad(rect(8 + self.shift, 8, 32 + self.shift, 32), Color::RED));
        }
        if self.show_secondary {
            base.push_primitive(quad(rect(24, 16, 56, 44), Color::BLUE));
        }
        layout.push_layer(base);
        if self.show_clipped {
            let mut overlay =
                LayoutLayer::new(2, rect(48, 0, 64, 48)).with_clip(rect(48, 8, 60, 40));
            overlay.push_primitive(quad(rect(40, 4, 72, 44), Color::GREEN));
            layout.push_layer(overlay);
        }
        layout
    }
}

struct CountingSource {
    inner: RetainedState,
    calls: Cell<u64>,
}

impl FrameLayoutSource for CountingSource {
    fn layout_frame(&self, screen: Rectangle) -> FrameLayout {
        self.calls.set(self.calls.get() + 1);
        self.inner.layout_frame(screen)
    }
}

fn oracle_for(state: &RetainedState) -> full_scene_oracle::Framebuffer {
    render_scene(&state.fresh_scene(), 64, 48)
}

#[test]
fn pipeline_paint_matches_oracle_for_changed_and_empty_frames() {
    let surface = Rc::new(TestSurface::new(64, 48));
    let mut presenter = CountingPresenter::new(surface.clone(), 64, 48);
    let mut pipeline = FramePipeline::new();
    let mut source = CountingSource {
        inner: RetainedState {
            background: Color::rgba(20, 30, 40, 255),
            show_primary: true,
            show_secondary: true,
            show_clipped: true,
            shift: 0,
        },
        calls: Cell::new(0),
    };

    // Frame 1: scheduled change renders the complete target once.
    pipeline.request_frame();
    let presented = pipeline
        .run_scheduled(&source, SCREEN, None, &mut presenter)
        .expect("frame 1")
        .expect("frame 1 requested");
    assert_eq!(presented.presentation, Presentation::SoftwareFrame { width: 64, height: 48 });
    assert_eq!(presenter.renders, 1, "one presenter render per scheduled frame");
    assert_eq!(source.calls.get(), 1);
    let frame1_scene = source.inner.fresh_scene();
    assert_eq!(presenter.rendered[0], frame1_scene, "pipeline frame equals from-scratch frame");
    assert!(!frame1_scene.is_empty());
    let oracle1 = oracle_for(&source.inner);
    assert_frames_eq("frame 1", &surface.framebuffer(), &oracle1);

    // Idle frame: no layout, prepaint, render, or presentation.
    assert_eq!(pipeline.run_scheduled(&source, SCREEN, None, &mut presenter).expect("idle"), None);
    assert_eq!(presenter.renders, 1, "idle frame must not render");
    assert_eq!(source.calls.get(), 1, "idle frame must not relayout");

    // Frame 2: changed state (moved primary, removed secondary) matches oracle.
    let source_inner = &mut source.inner;
    source_inner.show_secondary = false;
    source_inner.shift = 5;
    pipeline.request_frame();
    let presented2 = pipeline
        .run_scheduled(&source, SCREEN, None, &mut presenter)
        .expect("frame 2")
        .expect("frame 2 requested");
    assert_eq!(presented2.primitives, source.inner.fresh_scene().len());
    assert_eq!(presenter.renders, 2);
    let frame2_scene = source.inner.fresh_scene();
    assert_eq!(presenter.rendered[1], frame2_scene);
    let oracle2 = oracle_for(&source.inner);
    assert_frames_eq("frame 2 changed state", &surface.framebuffer(), &oracle2);
    assert_ne!(surface.framebuffer(), oracle1);

    // Frame 3: empty content and new background fully overwrite frame 2.
    source.inner.show_primary = false;
    source.inner.show_clipped = false;
    source.inner.background = Color::rgba(7, 8, 9, 255);
    pipeline.request_frame();
    let presented3 = pipeline
        .run_scheduled(&source, SCREEN, None, &mut presenter)
        .expect("frame 3")
        .expect("frame 3 requested");
    assert_eq!(presenter.renders, 3);
    assert_eq!(presented3.primitives, 0);
    let frame3_scene = source.inner.fresh_scene();
    assert_eq!(frame3_scene.bounds, SCREEN);
    assert_eq!(frame3_scene.background, source.inner.background);
    assert!(frame3_scene.is_empty());
    assert_eq!(presenter.rendered[2], frame3_scene);
    let oracle3 = oracle_for(&source.inner);
    assert_frames_eq("frame 3 empty removed content", &surface.framebuffer(), &oracle3);
    assert_eq!(surface.framebuffer().pixel(32, 24), [7, 8, 9, 255]);

    let stats = pipeline.stats();
    assert_eq!(stats.layout_phases, 3);
    assert_eq!(stats.prepaint_phases, 3);
    assert_eq!(stats.paint_phases, 3);
    assert_eq!(stats.presented, 3);
    assert_eq!(stats.failed, 0);
    let scheduler = pipeline.scheduler_stats();
    assert_eq!(scheduler.presented, 3);
    assert_eq!(scheduler.idle, 1);
    assert_eq!(
        pipeline.phase_log(),
        &[
            r9_gpui::frame::PhaseLogEntry { sequence: 1, phase: FramePhase::Layout },
            r9_gpui::frame::PhaseLogEntry { sequence: 1, phase: FramePhase::Prepaint },
            r9_gpui::frame::PhaseLogEntry { sequence: 1, phase: FramePhase::Paint },
            r9_gpui::frame::PhaseLogEntry { sequence: 2, phase: FramePhase::Layout },
            r9_gpui::frame::PhaseLogEntry { sequence: 2, phase: FramePhase::Prepaint },
            r9_gpui::frame::PhaseLogEntry { sequence: 2, phase: FramePhase::Paint },
            r9_gpui::frame::PhaseLogEntry { sequence: 3, phase: FramePhase::Layout },
            r9_gpui::frame::PhaseLogEntry { sequence: 3, phase: FramePhase::Prepaint },
            r9_gpui::frame::PhaseLogEntry { sequence: 3, phase: FramePhase::Paint },
        ]
    );
}

struct MockMaliPresenter {
    renders: u64,
    rendered: Vec<Scene>,
    next_fence: u64,
}

impl ScenePresenter for MockMaliPresenter {
    fn resize(&mut self, _width: u32, _height: u32) -> Result<(), PresenterError> {
        Ok(())
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.renders += 1;
        self.rendered.push(scene.clone());
        self.next_fence += 1;
        let width = scene.bounds.dx().max(1) as u32;
        let height = scene.bounds.dy().max(1) as u32;
        Ok(PresentedFrame {
            presentation: Presentation::MaliSlot { slot: 2, fence: self.next_fence },
            width,
            height,
            fence: Some(self.next_fence),
            software: false,
            primitives: scene.len(),
            draw_calls: scene.len(),
            atlas_uploads: 0,
        })
    }

    fn uses_gpu(&self) -> bool {
        true
    }
}

#[test]
fn pipeline_paints_through_mali_mock_presenter() {
    let mut presenter = MockMaliPresenter { renders: 0, rendered: Vec::new(), next_fence: 0 };
    let layout = FrameLayout::new(SCREEN).with_background(Color::rgba(9, 8, 7, 255)).with_layer({
        let mut layer = LayoutLayer::new(1, rect(0, 0, 64, 48));
        layer.push_primitive(quad(rect(4, 4, 24, 24), Color::RED));
        layer
    });
    let frame = Prepaint::new(&layout).build().expect("prepaint");
    let presented = Paint::paint(&frame, &mut presenter).expect("mali mock paint");
    assert_eq!(presented.presentation, Presentation::MaliSlot { slot: 2, fence: 1 });
    assert!(presented.uses_gpu());
    assert_eq!(presenter.renders, 1);
    assert_eq!(presenter.rendered[0], frame.scene().clone());

    let mut pipeline = FramePipeline::new();
    pipeline.request_frame();
    let presented = pipeline
        .run_scheduled(&layout, SCREEN, None, &mut presenter)
        .expect("scheduled mali mock")
        .expect("requested");
    assert_eq!(presented.presentation, Presentation::MaliSlot { slot: 2, fence: 2 });
    assert_eq!(presenter.renders, 2);
    assert_eq!(pipeline.run_scheduled(&layout, SCREEN, None, &mut presenter).expect("idle"), None);
    assert_eq!(presenter.renders, 2, "idle frame never renders through Mali mock");
}

#[test]
fn standalone_paint_renders_complete_scene_with_background() {
    let layout = FrameLayout::new(rect(0, 0, 32, 24))
        .with_background(Color::rgba(0x12, 0x34, 0x56, 255))
        .with_layer({
            let mut layer = LayoutLayer::new(1, rect(0, 0, 32, 24));
            layer.push_primitive(quad(rect(4, 4, 16, 16), Color::RED));
            layer
        });
    let frame = Prepaint::new(&layout).build().expect("prepaint");
    let surface = Rc::new(TestSurface::new(32, 24));
    let mut presenter = SoftwareScenePresenter::new(surface.clone(), 32, 24);
    let presented = Paint::paint(&frame, &mut presenter).expect("paint");
    assert_eq!(presented.presentation, Presentation::SoftwareFrame { width: 32, height: 24 });
    assert_eq!(presented.primitives, 1);
    let expected = render_scene(frame.scene(), 32, 24);
    assert_frames_eq("standalone paint complete clear", &surface.framebuffer(), &expected);
}

// ---------------------------------------------------------------------------
// Idle frames, phase ordering, and bounded scheduling
// ---------------------------------------------------------------------------

#[test]
fn idle_frames_run_no_phases_and_no_presenter_render() {
    let surface = Rc::new(TestSurface::new(64, 48));
    let mut presenter = CountingPresenter::new(surface, 64, 48);
    let mut pipeline = FramePipeline::new();
    let source = CountingSource {
        inner: RetainedState {
            background: Color::BLACK,
            show_primary: true,
            show_secondary: false,
            show_clipped: false,
            shift: 0,
        },
        calls: Cell::new(0),
    };

    assert_eq!(pipeline.run_scheduled(&source, SCREEN, None, &mut presenter).expect("idle"), None);
    assert_eq!(pipeline.run_scheduled(&source, SCREEN, None, &mut presenter).expect("idle"), None);
    assert_eq!(presenter.renders, 0);
    assert_eq!(source.calls.get(), 0);
    assert!(pipeline.phase_log().is_empty());
    assert_eq!(pipeline.stats(), Default::default());
    assert_eq!(pipeline.scheduler_stats().idle, 2);
    assert_eq!(pipeline.begin_frame(), None);
    assert_eq!(pipeline.scheduler_stats().idle, 3);

    pipeline.request_frame();
    assert_eq!(pipeline.pending_depth(), 1);
    assert!(
        pipeline.run_scheduled(&source, SCREEN, None, &mut presenter).expect("frame").is_some()
    );
    assert_eq!(presenter.renders, 1);
    assert_eq!(source.calls.get(), 1);
    assert_eq!(pipeline.run_scheduled(&source, SCREEN, None, &mut presenter).expect("idle"), None);
    assert_eq!(presenter.renders, 1);
    assert_eq!(source.calls.get(), 1);
}

#[test]
fn pipeline_enforces_layout_prepaint_paint_order() {
    let surface = Rc::new(TestSurface::new(64, 48));
    let mut presenter = CountingPresenter::new(surface, 64, 48);
    let layout = FrameLayout::new(SCREEN).with_background(Color::rgba(1, 2, 3, 255));
    let standalone = Prepaint::new(&layout).build().expect("standalone prepaint");
    let standalone_frame = standalone.clone();

    let mut pipeline = FramePipeline::new();
    // No active frame: pipeline refuses every phase and never renders.
    assert!(matches!(
        pipeline.paint(FrameTicket { sequence: 1 }, &standalone_frame, &mut presenter),
        Err(FramePipelineError::NoActiveFrame(FramePhase::Paint))
    ));
    assert_eq!(presenter.renders, 0);

    pipeline.request_frame();
    let ticket = pipeline.begin_frame().expect("requested frame");
    assert_eq!(ticket.sequence, 1);

    // Prepaint/paint before layout are rejected without touching the presenter.
    assert!(matches!(
        pipeline.prepaint(ticket, None),
        Err(FramePipelineError::PhaseOutOfOrder {
            expected: FramePhase::Layout,
            current: None,
            attempted: FramePhase::Prepaint,
        })
    ));
    assert!(matches!(
        pipeline.paint(ticket, &standalone_frame, &mut presenter),
        Err(FramePipelineError::PhaseOutOfOrder {
            expected: FramePhase::Prepaint,
            current: None,
            attempted: FramePhase::Paint,
        })
    ));
    assert_eq!(presenter.renders, 0);

    // Wrong ticket cannot advance or paint.
    assert!(matches!(
        pipeline.layout(FrameTicket { sequence: 99 }, layout.clone()),
        Err(FramePipelineError::TicketMismatch { expected: 1, got: 99 })
    ));
    pipeline.layout(ticket, layout).expect("layout");
    assert_eq!(pipeline.active_phase(), Some(FramePhase::Layout));
    assert!(matches!(
        pipeline.prepaint(FrameTicket { sequence: 99 }, None),
        Err(FramePipelineError::TicketMismatch { expected: 1, got: 99 })
    ));
    let frame = pipeline.prepaint(ticket, None).expect("prepaint");
    assert_eq!(frame.sequence(), Some(1));
    assert_eq!(pipeline.active_phase(), Some(FramePhase::Prepaint));

    // A standalone PrepaintFrame has no pipeline sequence and is rejected.
    assert!(matches!(
        pipeline.paint(ticket, &standalone_frame, &mut presenter),
        Err(FramePipelineError::FrameSequenceMismatch { expected: 1, actual: None })
    ));
    assert_eq!(presenter.renders, 0);

    // Pipeline's own prepaint frame paints exactly once.
    let presented = pipeline.paint(ticket, &frame, &mut presenter).expect("paint");
    assert_eq!(presented.width, 64);
    assert_eq!(presenter.renders, 1);
    assert_eq!(presenter.rendered[0], frame.scene().clone());
    assert_eq!(pipeline.active_phase(), None);
    assert!(!pipeline.is_in_flight());
    assert!(matches!(
        pipeline.paint(ticket, &frame, &mut presenter),
        Err(FramePipelineError::NoActiveFrame(FramePhase::Paint))
    ));
    assert_eq!(presenter.renders, 1, "no double presentation");

    let log: Vec<(u64, FramePhase)> =
        pipeline.phase_log().iter().map(|entry| (entry.sequence, entry.phase)).collect();
    assert_eq!(
        log,
        vec![(1, FramePhase::Layout), (1, FramePhase::Prepaint), (1, FramePhase::Paint),]
    );
    let stats = pipeline.stats();
    assert_eq!(stats.layout_phases, 1);
    assert_eq!(stats.prepaint_phases, 1);
    assert_eq!(stats.paint_phases, 1);
    assert_eq!(stats.presented, 1);

    // Aborting an in-flight frame releases the scheduler slot and counts dropped.
    pipeline.request_frame();
    let abort_ticket = pipeline.begin_frame().expect("abort frame");
    assert_eq!(abort_ticket.sequence, 2);
    assert!(pipeline.abort_frame());
    assert!(!pipeline.is_in_flight());
    assert_eq!(pipeline.stats().aborted, 1);
    assert_eq!(pipeline.scheduler_stats().dropped, 1);
    assert!(!pipeline.abort_frame());
}

#[test]
fn scheduler_bounds_burst_requests_to_depth_one() {
    let surface = Rc::new(TestSurface::new(64, 48));
    let mut presenter = CountingPresenter::new(surface, 64, 48);
    let mut pipeline = FramePipeline::new();
    let source = FrameLayout::new(SCREEN).with_background(Color::rgba(3, 4, 5, 255));

    for _ in 0..1000 {
        pipeline.request_frame();
    }
    assert_eq!(pipeline.pending_depth(), 1, "pending depth bounded to one");
    assert_eq!(pipeline.scheduler_stats().coalesced, 999);
    let first = pipeline
        .run_scheduled(&source, SCREEN, None, &mut presenter)
        .expect("burst frame")
        .expect("coalesced burst produces one frame");
    assert_eq!(first.primitives, 0);
    assert_eq!(presenter.renders, 1);
    assert_eq!(pipeline.pending_depth(), 0);

    // Requests arriving while a frame is in flight coalesce into one pending follow-up.
    pipeline.request_frame();
    let ticket = pipeline.begin_frame().expect("manual frame");
    assert_eq!(ticket.sequence, 2);
    assert_eq!(pipeline.in_flight_depth(), 1);
    for _ in 0..50 {
        pipeline.request_frame();
        assert_eq!(pipeline.pending_depth(), 1);
        assert_eq!(pipeline.in_flight_depth(), 1);
    }
    assert_eq!(pipeline.begin_frame(), None, "at most one in-flight frame");
    pipeline
        .layout(ticket, FrameLayout::new(SCREEN).with_background(Color::rgba(3, 4, 5, 255)))
        .expect("layout");
    let frame = pipeline.prepaint(ticket, None).expect("prepaint");
    pipeline.paint(ticket, &frame, &mut presenter).expect("paint");
    assert_eq!(presenter.renders, 2);
    assert_eq!(pipeline.pending_depth(), 1, "follow-up coalesced");
    assert!(!pipeline.is_in_flight());

    let follow = pipeline
        .run_scheduled(&source, SCREEN, None, &mut presenter)
        .expect("follow-up")
        .expect("coalesced follow-up frame");
    assert_eq!(follow.presentation, Presentation::SoftwareFrame { width: 64, height: 48 });
    assert_eq!(presenter.renders, 3);
    assert_eq!(pipeline.pending_depth(), 0);
    assert_eq!(pipeline.in_flight_depth(), 0);

    // Idle after the burst: no render.
    assert_eq!(pipeline.run_scheduled(&source, SCREEN, None, &mut presenter).expect("idle"), None);
    assert_eq!(presenter.renders, 3);
    assert_eq!(presenter.rendered.len(), 3);
    for scene in &presenter.rendered {
        assert_eq!(scene.bounds, SCREEN);
        assert_eq!(scene.background, Color::rgba(3, 4, 5, 255));
    }
    let stats = pipeline.scheduler_stats();
    assert_eq!(stats.requested, 1000 + 1 + 50);
    assert_eq!(stats.coalesced, 999 + 49);
    assert_eq!(stats.presented, 3);
    assert_eq!(stats.dropped, 0);
    assert_eq!(stats.idle, 1);
    let pipeline_stats = pipeline.stats();
    assert_eq!(pipeline_stats.layout_phases, 3);
    assert_eq!(pipeline_stats.prepaint_phases, 3);
    assert_eq!(pipeline_stats.paint_phases, 3);
    assert_eq!(pipeline_stats.presented, 3);
}
