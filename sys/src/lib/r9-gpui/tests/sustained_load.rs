//! P6 sustained-load, memory-pressure, and frame-time evidence.
//!
//! All tests are host-only: software frames compare against the full-scene CPU
//! reference, Mali jobs decode through the neutral device-packet oracle, and
//! V3D packets decode through the BCL/RCL packet oracle. No physical GPU or
//! display hardware is exercised or claimed here.

#![allow(dead_code)]

mod full_scene_oracle;
mod mali_support;
mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Instant;

use r9_draw::{Color, Point, Rectangle};
use r9_font::UiFont;
use r9_gpui::atlas::{AtlasKind, AtlasTile, GlyphAtlas, GlyphKey, SharedGlyphAtlas};
use r9_gpui::composition::{CursorImage, SoftwareCursor, SweepOverlay};
use r9_gpui::frame::{FrameLayout, FrameLayoutSource, LayoutHitbox, LayoutLayer, LayoutText};
use r9_gpui::presenter::PresenterCapabilities;
use r9_gpui::scene::{
    PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow, Underline,
};
use r9_gpui::text::TextPainter;
use r9_gpui::{
    FramePipeline, GpuWindowFactory, MaliDevice, MaliPresenter, MaliPresenterConfig, MaliWaitMode,
    Presentation, PresentedFrame, PresenterError, R9Platform, ScenePresenter,
    SoftwareScenePresenter, SoftwareSurface, V3dPresenter, WindowOptions, WindowRenderPath,
};

use full_scene_oracle::Framebuffer;
use full_scene_oracle::mali::{mali_draw_stream, render_mali_last_submit};
use full_scene_oracle::v3d::{self, MockV3dDevice, V3dMockState, V3dShaderKind};
use full_scene_oracle::{
    OracleKind, SENTINEL, assert_draw_order, assert_frames_eq, blend_rgba, coverage_alpha,
    oracle_draws, render_scene, rgba,
};
use mali_support::{MockMaliDevice, MockMaliState};
use support::{MockWsys, test_display};

static BENCH_LOCK: Mutex<()> = Mutex::new(());

const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn quad(bounds: Rectangle, color: Color) -> ScenePrimitive {
    ScenePrimitive::Quad(Quad::new(bounds, color))
}

fn shadow(bounds: Rectangle, color: Color, blur: f32) -> ScenePrimitive {
    ScenePrimitive::Shadow(Shadow::new(bounds, color, blur))
}

fn underline(bounds: Rectangle, color: Color, thickness: f32) -> ScenePrimitive {
    ScenePrimitive::Underline(Underline::new(bounds, color, thickness))
}

fn size_for_frame(frame: u64) -> (u32, u32) {
    match frame {
        0..75 => (128, 96),
        75..150 => (144, 108),
        150..225 => (112, 96),
        _ => (128, 96),
    }
}

fn is_resize_frame(frame: u64) -> bool {
    matches!(frame, 0 | 75 | 150 | 225)
}

fn is_atlas_clear_frame(frame: u64) -> bool {
    matches!(frame, 100 | 200)
}

fn sample_frame(frame: u64, samples: u64) -> bool {
    frame % 25 == 0
        || frame + 1 == samples
        || is_resize_frame(frame)
        || matches!(frame, 99 | 100 | 101 | 199 | 200 | 201)
}

/// Retained desktop state rendered through the explicit layout/prepaint/paint
/// pipeline. Geometry changes every frame: scrolling text, moving cursor and
/// sweep, overlapping occluded windows, clipped off-screen content, and
/// frame-dependent text/atlas updates.
#[derive(Clone)]
struct SustainedDesktop {
    frame: u64,
    poly_tile: AtlasTile,
    cursor_tile: AtlasTile,
}

impl SustainedDesktop {
    fn new(poly_tile: AtlasTile, cursor_tile: AtlasTile) -> Self {
        Self { frame: 0, poly_tile, cursor_tile }
    }

    fn tick(&mut self, frame: u64) {
        self.frame = frame;
    }

    fn alpha_char(&self, offset: usize) -> char {
        ALPHABET[(self.frame as usize + offset) % ALPHABET.len()] as char
    }
}

impl FrameLayoutSource for SustainedDesktop {
    fn layout_frame(&self, screen: Rectangle) -> FrameLayout {
        let screen = screen.canonical();
        let dx = screen.dx().max(1);
        let dy = screen.dy().max(1);
        let frame = self.frame;
        let background = Color::rgba(10 + (frame % 7) as u8, 14 + (frame % 5) as u8, 22, 255);
        let mut layout = FrameLayout::new(screen).with_background(background);

        // Base desktop, panel, and status bar.
        let mut base = LayoutLayer::new(1, screen).with_clip(screen).with_revision(frame);
        base.push_primitive(quad(rect(0, 0, dx, dy), Color::rgba(26, 32, 44, 255)));
        base.push_primitive(quad(rect(0, dy - 13, dx, dy), Color::rgba(44, 52, 68, 255)));
        base.push_primitive(underline(
            rect(2, dy - 14, dx - 2, dy - 13),
            Color::rgba(120, 140, 170, 255),
            1.0,
        ));
        base.push_hitbox(LayoutHitbox::new(1, screen));
        layout.push_layer(base);

        // Window A: textured content, text updates, wrapped text, underline.
        let ax0 = 4;
        let ay0 = 15;
        let ax1 = (dx - 36).max(ax0 + 12);
        let ay1 = (dy - 16).max(ay0 + 12);
        let a_bounds = rect(ax0, ay0, ax1, ay1);
        let mut win_a = LayoutLayer::new(2, a_bounds).with_clip(a_bounds).with_revision(frame);
        win_a.push_primitive(shadow(
            rect(ax0 + 2, ay0 + 3, ax1 - 1, ay1 + 1),
            Color::rgba(0, 0, 0, 110),
            0.0,
        ));
        win_a.push_primitive(ScenePrimitive::Quad(
            Quad::new(a_bounds, Color::rgba(226, 230, 236, 255))
                .with_border(Color::rgba(36, 44, 56, 255), [1.0; 4])
                .with_radius([2.0; 4]),
        ));
        win_a.push_primitive(quad(
            rect(ax0 + 1, ay0 + 1, ax1 - 1, ay0 + 12),
            Color::rgba(48, 92, 156, 255),
        ));
        let title = format!("w{:02} {}", frame % 100, self.alpha_char(0));
        win_a.push_text(LayoutText::at(
            title,
            ax0 + 4,
            ay0 + 2,
            rect(ax0 + 1, ay0 + 1, ax1 - 1, ay0 + 13),
            Color::WHITE,
            1,
        ));
        let body = format!(
            "f{:04} {}{}{}",
            frame % 10000,
            self.alpha_char(0),
            self.alpha_char(7),
            (frame % 10)
        );
        win_a.push_text(LayoutText::at(
            body,
            ax0 + 4,
            ay0 + 16,
            rect(ax0 + 1, ay0 + 13, ax1 - 1, ay1 - 2),
            Color::rgba(20, 28, 38, 255),
            1,
        ));
        let wrapped_text =
            format!("sustained {} load {} text", self.alpha_char(13), self.alpha_char(29));
        win_a.push_text(LayoutText::wrapped(
            wrapped_text,
            rect(ax0 + 4, ay0 + 30, ax1 - 4, (ay1 - 2).max(ay0 + 31)),
            rect(ax0 + 1, ay0 + 13, ax1 - 1, ay1 - 1),
            Color::rgba(30, 40, 52, 255),
            1,
            0,
        ));
        let icon = rect(ax1 - 18, ay0 + 16, ax1 - 4, ay0 + 30);
        win_a.push_primitive(ScenePrimitive::PolychromeSprite(PolychromeSprite {
            bounds: icon,
            clip: icon,
            tile: self.poly_tile,
            opacity: 0.75,
        }));
        win_a.push_primitive(underline(
            rect(ax0 + 4, ay1 - 8, ax1 - 4, ay1 - 6),
            Color::rgba(200, 48, 48, 255),
            2.0,
        ));
        win_a.push_hitbox(LayoutHitbox::new(200, a_bounds));
        layout.push_layer(win_a);

        // Window B: overlaps window A (occlusion), clipped content extends past
        // its layer clip.
        let bx0 = (dx / 2) - 6;
        let bx1 = (dx - 5).max(bx0 + 12);
        let by0 = 24;
        let by1 = (dy - 12).max(by0 + 14);
        let b_bounds = rect(bx0, by0, bx1, by1);
        let b_clip = rect(bx0, by0, bx1, (by1 - 4).max(by0 + 1));
        let mut win_b = LayoutLayer::new(3, b_bounds).with_clip(b_clip).with_revision(frame);
        win_b.push_primitive(shadow(
            rect(bx0 + 1, by0 + 2, bx1 - 1, by1),
            Color::rgba(0, 0, 0, 90),
            0.0,
        ));
        win_b.push_primitive(ScenePrimitive::Quad(
            Quad::new(b_bounds, Color::rgba(250, 246, 232, 255))
                .with_border(Color::rgba(70, 60, 40, 255), [1.0; 4]),
        ));
        win_b.push_primitive(quad(
            rect(bx0 + 1, by0 + 1, bx1 - 1, by0 + 12),
            Color::rgba(188, 96, 32, 255),
        ));
        win_b.push_text(LayoutText::in_rect(
            format!("B {:03}", frame % 1000),
            rect(bx0 + 2, by0 + 2, bx1 - 2, by0 + 13),
            rect(bx0 + 1, by0 + 1, bx1 - 1, by0 + 12),
            Color::BLACK,
            1,
            2,
        ));
        win_b.push_text(LayoutText::at(
            format!("{}{}", self.alpha_char(3), (frame / 2) % 100),
            bx0 + 4,
            by0 + 16,
            rect(bx0 + 1, by0 + 13, bx1 - 1, by1 - 2),
            Color::rgba(30, 30, 30, 255),
            1,
        ));
        let icon_b = rect(bx1 - 16, by0 + 16, bx1 - 4, by0 + 28);
        win_b.push_primitive(ScenePrimitive::PolychromeSprite(PolychromeSprite {
            bounds: icon_b,
            clip: icon_b,
            tile: self.poly_tile,
            opacity: 1.0,
        }));
        win_b.push_primitive(quad(
            rect(bx0 + 2, by1 - 6, bx1 - 2, by1 + 6),
            Color::rgba(90, 160, 220, 180),
        ));
        win_b.push_primitive(underline(
            rect(bx0 + 4, by0 + 31, bx1 - 4, by0 + 33),
            Color::rgba(40, 120, 80, 255),
            2.0,
        ));
        win_b.push_hitbox(LayoutHitbox::new(201, b_bounds));
        layout.push_layer(win_b);

        // Faded layer: partial opacity over the desktop.
        let cx0 = (dx - 44).max(2);
        let cx1 = (dx - 4).max(cx0 + 8);
        let cy0 = 4;
        let cy1 = 15;
        let mut faded = LayoutLayer::new(4, rect(cx0, cy0, cx1, cy1))
            .with_clip(rect(cx0, cy0, cx1, cy1))
            .with_opacity(0.6)
            .with_revision(frame);
        faded.push_primitive(quad(
            rect(cx0, cy0, cx1, cy1),
            Color::rgba(140, 70, 200, 255),
        ));
        faded.push_text(LayoutText::at(
            format!("{:02}", (frame / 10) % 100),
            cx0 + 2,
            cy0,
            rect(cx0, cy0, cx1, cy1),
            Color::WHITE,
            1,
        ));
        layout.push_layer(faded);

        // Layer extending beyond the screen with a tighter clip.
        let d_bounds = rect(dx - 34, dy - 26, dx + 16, dy + 10);
        let d_clip = rect(dx - 30, dy - 22, dx - 4, dy - 3);
        let mut clipped = LayoutLayer::new(5, d_bounds).with_clip(d_clip).with_revision(frame);
        clipped.push_primitive(quad(
            rect(dx - 44, dy - 32, dx + 26, dy + 16),
            Color::rgba(255, 128, 0, 170),
        ));
        clipped.push_primitive(underline(
            rect(dx - 32, dy - 10, dx - 2, dy - 8),
            Color::rgba(0, 255, 180, 255),
            1.0,
        ));
        clipped.push_text(LayoutText::at(
            format!("clip{:02}", frame % 100),
            dx - 28,
            dy - 20,
            rect(dx - 30, dy - 22, dx - 4, dy - 4),
            Color::WHITE,
            1,
        ));
        layout.push_layer(clipped);

        let sweep_x = 6 + ((frame * 5) % (dx.saturating_sub(30).max(1) as u64)) as i32;
        let sweep_y = 8 + ((frame * 3) % (dy.saturating_sub(28).max(1) as u64)) as i32;
        layout = layout.with_sweep(SweepOverlay::new(
            rect(sweep_x, sweep_y, sweep_x + 20, sweep_y + 12),
            1,
            Color::rgba(255, 220, 88, 255),
        ));

        let cursor_x = 2 + ((frame * 7) % (dx.saturating_sub(6).max(1) as u64)) as i32;
        let cursor_y = 2 + ((frame * 4) % (dy.saturating_sub(6).max(1) as u64)) as i32;
        let cursor = SoftwareCursor::new(
            CursorImage::solid(3, 3, [255, 255, 255, 255]),
            Point::new(cursor_x, cursor_y),
            screen,
        )
        .with_tile(Some(self.cursor_tile))
        .with_alpha(0.75);
        layout.with_cursor(cursor).with_cursor_overlay(rect(bx0, by0, bx0 + 10, by0 + 10))
    }
}

fn insert_scenario_tiles(atlas: &SharedGlyphAtlas) -> (AtlasTile, AtlasTile) {
    let poly_pixels = vec![255u8; 16 * 16 * 4];
    let cursor_pixels = vec![255u8; 4 * 4 * 4];
    let mut atlas = atlas.borrow_mut();
    let poly = atlas
        .insert(GlyphKey::new(900, 1, 8, AtlasKind::Polychrome), 16, 16, &poly_pixels)
        .expect("scenario poly tile");
    let cursor = atlas
        .insert(GlyphKey::new(900, 2, 8, AtlasKind::Polychrome), 4, 4, &cursor_pixels)
        .expect("scenario cursor tile");
    (poly, cursor)
}

fn shared_painter(atlas: &SharedGlyphAtlas) -> TextPainter {
    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    TextPainter::with_shared_atlas_and_font(Rc::clone(atlas), font)
}

fn atlas_plane_bytes(atlas: &SharedGlyphAtlas) -> usize {
    let atlas = atlas.borrow();
    let (mw, mh) = atlas.dimensions(AtlasKind::Monochrome);
    let (pw, ph) = atlas.dimensions(AtlasKind::Polychrome);
    mw as usize * mh as usize + pw as usize * ph as usize * 4
}

fn pending_upload_stats(atlas: &SharedGlyphAtlas) -> (usize, usize) {
    let atlas = atlas.borrow();
    let count = atlas.pending_len();
    let bytes = atlas.pending_uploads().iter().map(|upload| upload.bytes.len()).sum();
    (count, bytes)
}

fn percentile_us(sorted: &[u64], numerator: usize, denominator: usize) -> f64 {
    let rank = (sorted.len() * numerator).div_ceil(denominator).clamp(1, sorted.len());
    sorted[rank - 1] as f64 / 1000.0
}

struct MeteredPresenter<P> {
    inner: P,
    atlas: SharedGlyphAtlas,
    capture: bool,
    captured: Option<Scene>,
    renders: u64,
    last_pending_uploads: usize,
    last_pending_upload_bytes: usize,
    peak_pending_uploads: usize,
    peak_pending_upload_bytes: usize,
    peak_scene_primitives: usize,
}

impl<P: ScenePresenter> MeteredPresenter<P> {
    fn new(inner: P, atlas: SharedGlyphAtlas) -> Self {
        Self {
            inner,
            atlas,
            capture: false,
            captured: None,
            renders: 0,
            last_pending_uploads: 0,
            last_pending_upload_bytes: 0,
            peak_pending_uploads: 0,
            peak_pending_upload_bytes: 0,
            peak_scene_primitives: 0,
        }
    }

    fn inner(&self) -> &P {
        &self.inner
    }

    fn inner_mut(&mut self) -> &mut P {
        &mut self.inner
    }

    fn take_captured(&mut self) -> Option<Scene> {
        self.captured.take()
    }
}

impl<P: ScenePresenter> ScenePresenter for MeteredPresenter<P> {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.inner.resize(width, height)
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        let (pending_uploads, pending_bytes) = pending_upload_stats(&self.atlas);
        self.last_pending_uploads = pending_uploads;
        self.last_pending_upload_bytes = pending_bytes;
        self.peak_pending_uploads = self.peak_pending_uploads.max(pending_uploads);
        self.peak_pending_upload_bytes = self.peak_pending_upload_bytes.max(pending_bytes);
        self.peak_scene_primitives = self.peak_scene_primitives.max(scene.len());
        if self.capture {
            self.captured = Some(scene.clone());
            self.capture = false;
        }
        let result = self.inner.render(scene);
        if result.is_ok() {
            self.renders += 1;
        }
        result
    }

    fn uses_gpu(&self) -> bool {
        self.inner.uses_gpu()
    }

    fn capabilities(&self) -> PresenterCapabilities {
        self.inner.capabilities()
    }

    fn shared_atlas(&self) -> Option<SharedGlyphAtlas> {
        Some(Rc::clone(&self.atlas))
    }
}

struct SustainedSurface {
    framebuffer: RefCell<Framebuffer>,
    flushes: Cell<u64>,
}

impl SustainedSurface {
    fn new(width: u32, height: u32) -> Self {
        Self {
            framebuffer: RefCell::new(Framebuffer::new(width, height, SENTINEL)),
            flushes: Cell::new(0),
        }
    }

    fn resize(&self, width: u32, height: u32) {
        *self.framebuffer.borrow_mut() = Framebuffer::new(width, height, SENTINEL);
    }

    fn framebuffer(&self) -> Framebuffer {
        self.framebuffer.borrow().clone()
    }
}

impl SoftwareSurface for SustainedSurface {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
        if rect.is_empty() || color.a() == 0 {
            return Ok(());
        }
        let mut fb = self.framebuffer.borrow_mut();
        let Some(rect) = rect.canonical().intersect(fb.screen_rect()) else { return Ok(()) };
        let src = rgba(color);
        let width = fb.width as usize;
        for y in rect.min.y..rect.max.y {
            for x in rect.min.x..rect.max.x {
                let off = (y as usize * width + x as usize) * 4;
                let mut dst = [
                    fb.pixels[off],
                    fb.pixels[off + 1],
                    fb.pixels[off + 2],
                    fb.pixels[off + 3],
                ];
                blend_rgba(&mut dst, src);
                fb.pixels[off..off + 4].copy_from_slice(&dst);
            }
        }
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        self.flushes.set(self.flushes.get() + 1);
        Ok(())
    }

    fn blend_mask(
        &self,
        bounds: Rectangle,
        clip: Rectangle,
        color: Color,
        mask: &[u8],
        mask_w: usize,
        mask_h: usize,
    ) -> Option<std::io::Result<()>> {
        if mask_w == 0 || mask_h == 0 || mask.len() < mask_w * mask_h {
            return None;
        }
        let Some(clip) = bounds.intersect(clip) else { return Some(Ok(())) };
        let mut fb = self.framebuffer.borrow_mut();
        let Some(clip) = clip.intersect(fb.screen_rect()) else { return Some(Ok(())) };
        let x_off = (clip.min.x - bounds.min.x).max(0) as usize;
        let y_off = (clip.min.y - bounds.min.y).max(0) as usize;
        let cols = (clip.dx().min(mask_w.saturating_sub(x_off) as i32)).max(0) as usize;
        let rows = (clip.dy().min(mask_h.saturating_sub(y_off) as i32)).max(0) as usize;
        let width = fb.width as usize;
        for row in 0..rows {
            let mask_row = (row + y_off) * mask_w;
            for col in 0..cols {
                let coverage = mask[mask_row + col + x_off];
                if coverage == 0 {
                    continue;
                }
                let alpha = coverage_alpha(color.a(), coverage);
                if alpha == 0 {
                    continue;
                }
                let x = clip.min.x + col as i32;
                let y = clip.min.y + row as i32;
                let off = (y as usize * width + x as usize) * 4;
                let mut dst = [
                    fb.pixels[off],
                    fb.pixels[off + 1],
                    fb.pixels[off + 2],
                    fb.pixels[off + 3],
                ];
                blend_rgba(&mut dst, [color.r(), color.g(), color.b(), alpha]);
                fb.pixels[off..off + 4].copy_from_slice(&dst);
            }
        }
        Some(Ok(()))
    }
}

fn assert_mali_matches_oracle(
    label: &str,
    state: &Rc<RefCell<MockMaliState>>,
    scene: &Scene,
    width: u32,
    height: u32,
) {
    let state = state.borrow();
    let pixels = render_mali_last_submit(&state);
    let expected = render_scene(scene, width, height);
    assert_frames_eq(label, &pixels, &expected);
    let (_header, draws) = mali_draw_stream(&state);
    let actual: Vec<(OracleKind, Rectangle)> =
        draws.iter().map(|draw| (draw.kind, draw.scissor)).collect();
    let expected_draws = oracle_draws(scene, width, height);
    assert_draw_order(label, &actual, &expected_draws);
}

fn assert_v3d_matches_oracle(
    label: &str,
    state: &Rc<RefCell<V3dMockState>>,
    scene: &Scene,
    width: u32,
    height: u32,
) {
    let state = state.borrow();
    let submit_index = state.submits.len().checked_sub(1).expect("V3D submit recorded");
    let draws = v3d::draw_stream(&state, submit_index);
    let actual: Vec<(V3dShaderKind, Rectangle)> = draws
        .iter()
        .map(|draw| (draw.shader, draw.draw.clip))
        .collect();
    let expected: Vec<(V3dShaderKind, Rectangle)> = oracle_draws(scene, width, height)
        .iter()
        .map(|draw| (V3dShaderKind::for_oracle(draw.kind), draw.clip))
        .collect();
    assert_eq!(
        actual, expected,
        "{label}: V3D ordered draw stream differs from back-to-front scene oracle"
    );
    assert_eq!(
        v3d::clear_word_for_submit(&state, submit_index),
        Some(v3d::clear_word(scene.background)),
        "{label}: V3D RCL clear word must equal Scene.background"
    );
}

// ---------------------------------------------------------------------------
// Software full-frame sustained load + timing
// ---------------------------------------------------------------------------

#[test]
fn sustained_software_full_scene_matches_oracle_and_reports_metrics() {
    let _bench = BENCH_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let atlas = GlyphAtlas::shared_with_size(1, 2, 128, 128);
    let (poly_tile, cursor_tile) = insert_scenario_tiles(&atlas);
    let painter = shared_painter(&atlas);
    let surface = Rc::new(SustainedSurface::new(128, 96));
    let software = SoftwareScenePresenter::new(surface.clone(), 128, 96)
        .with_shared_atlas(Rc::clone(&atlas));
    let mut presenter = MeteredPresenter::new(software, Rc::clone(&atlas));
    let mut pipeline = FramePipeline::new();
    let mut desktop = SustainedDesktop::new(poly_tile, cursor_tile);

    const SAMPLES: u64 = 300;
    let mut times_us = Vec::with_capacity(SAMPLES as usize);
    let mut peak_logical_bytes = 0usize;
    let peak_bo_bytes = 0usize;
    let mut idle_checks = 0u64;
    let mut resize_frames = 0u64;
    let mut atlas_clear_frames = 0u64;
    let atlas_before = atlas_plane_bytes(&atlas);

    for frame in 0..SAMPLES {
        let (width, height) = size_for_frame(frame);
        let screen = rect(0, 0, width as i32, height as i32);
        if is_resize_frame(frame) {
            surface.resize(width, height);
            ScenePresenter::resize(&mut presenter, width, height).expect("software resize");
            resize_frames += 1;
        }
        if is_atlas_clear_frame(frame) {
            atlas.borrow_mut().clear_plane(AtlasKind::Monochrome);
            atlas_clear_frames += 1;
        }
        desktop.tick(frame);
        pipeline.request_frame();
        let capture = sample_frame(frame, SAMPLES);
        presenter.capture = capture;
        let start = Instant::now();
        let presented = pipeline
            .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
            .expect("scheduled software frame")
            .expect("frame was requested");
        let elapsed_us = start.elapsed().as_nanos().max(1) as u64;
        times_us.push(elapsed_us);
        assert_eq!(presented.width, width);
        assert_eq!(presented.height, height);
        assert_eq!(
            presented.presentation,
            Presentation::SoftwareFrame { width, height },
            "software full-frame presentation identity"
        );
        assert!(presented.software);
        assert_eq_pending_drained(&atlas, frame);
        if is_atlas_clear_frame(frame) {
            assert!(presented.atlas_uploads > 0, "clear/reinsert frame must re-upload glyphs");
        }

        let (pending_uploads, pending_bytes) = pending_upload_stats(&atlas);
        assert_eq!(pending_uploads, 0, "software presenter drains shared atlas uploads");
        assert_eq!(pending_bytes, 0);
        let logical = width as usize * height as usize * 4
            + atlas_before
            + presenter.last_pending_upload_bytes;
        peak_logical_bytes = peak_logical_bytes.max(logical);

        if capture {
            let scene = presenter.take_captured().expect("captured sampled scene");
            let actual = surface.framebuffer();
            let expected = render_scene(&scene, width, height);
            assert_frames_eq(
                &format!("software sustained frame {frame} {width}x{height}"),
                &actual,
                &expected,
            );
        }

        if frame % 50 == 25 {
            let renders_before = presenter.renders;
            let flushes_before = surface.flushes.get();
            assert_eq!(
                pipeline
                    .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
                    .expect("idle scheduled call"),
                None,
                "idle frame must not render"
            );
            assert_eq!(presenter.renders, renders_before);
            assert_eq!(surface.flushes.get(), flushes_before);
            idle_checks += 1;
        }
    }

    let stats = pipeline.stats();
    assert_eq!(stats.presented, SAMPLES);
    assert_eq!(stats.failed, 0);
    assert_eq!(presenter.renders, SAMPLES);
    assert_eq!(surface.flushes.get(), SAMPLES);
    assert_eq!(pipeline.scheduler_stats().idle, idle_checks);
    assert_eq!(resize_frames, 4);
    assert_eq!(atlas_clear_frames, 2);
    assert!(atlas.borrow().stats().clears >= 2);
    assert!(atlas.borrow().len() > 0, "glyphs reinserted after atlas clears");
    assert_eq!(atlas.borrow().pending_len(), 0, "no pending upload accumulation");
    assert!(presenter.peak_scene_primitives <= 256, "scene size not bounded: {}", presenter.peak_scene_primitives);
    assert!(presenter.peak_pending_upload_bytes <= 64 * 1024, "pending upload bytes not bounded");
    let final_logical = 128usize * 96 * 4 + atlas_plane_bytes(&atlas);
    assert!(
        peak_logical_bytes <= final_logical + 64 * 1024,
        "logical memory grew unbounded: peak {peak_logical_bytes} final baseline {final_logical}"
    );

    let mut sorted = times_us.clone();
    sorted.sort_unstable();
    let p50 = percentile_us(&sorted, 50, 100);
    let p95 = percentile_us(&sorted, 95, 100);
    let p99 = percentile_us(&sorted, 99, 100);
    println!(
        "P6_METRICS backend=software_framebuffer samples={SAMPLES} p50_us={p50:.1} p95_us={p95:.1} p99_us={p99:.1} peak_logical_bytes={peak_logical_bytes} peak_bo_bytes={peak_bo_bytes} peak_pending_uploads={} peak_pending_upload_bytes={} peak_scene_primitives={}",
        presenter.peak_pending_uploads,
        presenter.peak_pending_upload_bytes,
        presenter.peak_scene_primitives
    );
}

fn assert_eq_pending_drained(atlas: &SharedGlyphAtlas, frame: u64) {
    assert_eq!(
        atlas.borrow().pending_len(),
        0,
        "frame {frame}: presenter must drain pending atlas uploads"
    );
}

// ---------------------------------------------------------------------------
// Mali mock full-frame sustained load + timing + packet oracle
// ---------------------------------------------------------------------------

#[test]
fn sustained_mali_full_scene_matches_oracle_and_reports_metrics() {
    let _bench = BENCH_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let (poly_tile, cursor_tile) = insert_scenario_tiles(&atlas);
    let painter = shared_painter(&atlas);
    let (device, state) = MockMaliDevice::new();
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
    let mali = MaliPresenter::from_shared_with_config_and_atlas(
        Rc::clone(&shared),
        128,
        96,
        MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
        Rc::clone(&atlas),
    )
    .expect("Mali presenter");
    let mut presenter = MeteredPresenter::new(mali, Rc::clone(&atlas));
    let mut pipeline = FramePipeline::new();
    let mut desktop = SustainedDesktop::new(poly_tile, cursor_tile);

    const SAMPLES: u64 = 300;
    let mut times_us = Vec::with_capacity(SAMPLES as usize);
    let mut peak_logical_bytes = 0usize;
    let mut peak_bo_bytes = 0usize;
    let mut peak_mock_submit_words = 0usize;
    let mut resize_frames = 0u64;
    let mut atlas_clear_frames = 0u64;
    let atlas_plane = atlas_plane_bytes(&atlas);

    for frame in 0..SAMPLES {
        let (width, height) = size_for_frame(frame);
        let screen = rect(0, 0, width as i32, height as i32);
        if is_resize_frame(frame) {
            presenter.resize(width, height).expect("Mali resize");
            resize_frames += 1;
        }
        if is_atlas_clear_frame(frame) {
            atlas.borrow_mut().clear_plane(AtlasKind::Monochrome);
            atlas_clear_frames += 1;
        }
        desktop.tick(frame);
        pipeline.request_frame();
        let capture = sample_frame(frame, SAMPLES);
        presenter.capture = capture;
        let start = Instant::now();
        let presented = pipeline
            .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
            .expect("scheduled Mali frame")
            .expect("frame was requested");
        let elapsed_ns = start.elapsed().as_nanos().max(1) as u64;
        times_us.push(elapsed_ns);
        assert!(presented.uses_gpu());
        assert_eq!(presented.width, width);
        assert_eq!(presented.height, height);
        assert!(
            matches!(presented.presentation, Presentation::MaliSlot { .. }),
            "Mali presentation identity: {:?}",
            presented.presentation
        );
        assert_eq!(
            atlas.borrow().pending_len(),
            0,
            "frame {frame}: Mali presenter must drain pending atlas uploads"
        );
        if is_atlas_clear_frame(frame) {
            assert!(presented.atlas_uploads > 0, "clear/reinsert frame re-uploads glyphs");
        }

        let (bo_bytes, submit_words, bo_count) = {
            let state = state.borrow();
            let bo_bytes: usize =
                state.sizes.values().map(|&size| size as usize).sum::<usize>();
            let words: usize = state.submits.last().map_or(0, |submit| submit.job.words.len());
            (bo_bytes, words, state.sizes.len())
        };
        assert_eq!(bo_count, 6, "triple-buffer Mali keeps exactly 6 BOs");
        let logical = bo_bytes + atlas_plane + presenter.last_pending_upload_bytes;
        peak_logical_bytes = peak_logical_bytes.max(logical);
        peak_bo_bytes = peak_bo_bytes.max(bo_bytes);
        peak_mock_submit_words = peak_mock_submit_words.max(submit_words);

        if capture {
            let scene = presenter.take_captured().expect("captured sampled scene");
            assert_mali_matches_oracle(
                &format!("Mali sustained frame {frame} {width}x{height}"),
                &state,
                &scene,
                width,
                height,
            );
        }
        if frame % 50 == 25 {
            let renders_before = presenter.renders;
            assert_eq!(
                pipeline
                    .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
                    .expect("idle scheduled call"),
                None
            );
            assert_eq!(presenter.renders, renders_before);
        }
    }

    let stats = pipeline.stats();
    assert_eq!(stats.presented, SAMPLES);
    assert_eq!(stats.failed, 0);
    assert_eq!(presenter.renders, SAMPLES);
    assert_eq!(resize_frames, 4);
    assert_eq!(atlas_clear_frames, 2);
    assert_eq_pending_drained(&atlas, SAMPLES - 1);
    assert!(atlas.borrow().len() > 0, "glyphs reinserted after atlas clears");
    let presenter_stats = presenter.inner().stats();
    assert_eq!(presenter_stats.frames_rendered, SAMPLES);
    assert_eq!(presenter_stats.render_failures, 0);
    assert_eq!(presenter_stats.flips, SAMPLES);
    assert!(presenter_stats.atlas_uploads > 0);
    assert!(presenter_stats.atlas_clears >= 2);
    assert!(presenter_stats.bo_frees >= 2, "resize frees old target BOs");
    assert_eq!(presenter_stats.target_reallocations, 3, "three geometry changes");
    assert!(presenter.peak_scene_primitives <= 256);
    assert!(presenter.peak_pending_upload_bytes <= 128 * 1024);
    assert!(
        peak_logical_bytes <= 12 * 1024 * 1024,
        "logical BO/atlas memory not bounded: {peak_logical_bytes}"
    );
    assert!(
        peak_mock_submit_words <= 8192,
        "Mali job words per frame not bounded: {peak_mock_submit_words}"
    );
    let final_bo_bytes: usize = {
        let state = state.borrow();
        state.sizes.values().map(|&size| size as usize).sum()
    };
    assert!(
        peak_bo_bytes <= final_bo_bytes + 512 * 1024,
        "BO peak {peak_bo_bytes} vs final {final_bo_bytes}"
    );
    assert_eq!(state.borrow().sizes.len(), 6);
    assert_eq!(state.borrow().frees.len(), 9, "three resizes free three old targets each");

    let mut sorted = times_us.clone();
    sorted.sort_unstable();
    let p50 = percentile_us(&sorted, 50, 100);
    let p95 = percentile_us(&sorted, 95, 100);
    let p99 = percentile_us(&sorted, 99, 100);
    println!(
        "P6_METRICS backend=mali_mock samples={SAMPLES} p50_us={p50:.1} p95_us={p95:.1} p99_us={p99:.1} peak_logical_bytes={peak_logical_bytes} peak_bo_bytes={peak_bo_bytes} peak_pending_uploads={} peak_pending_upload_bytes={} peak_scene_primitives={} peak_job_words={peak_mock_submit_words}",
        presenter.peak_pending_uploads,
        presenter.peak_pending_upload_bytes,
        presenter.peak_scene_primitives
    );

    drop(presenter);
    let state = state.borrow();
    assert!(state.mem.is_empty(), "Mali drop must free every BO");
    assert!(state.sizes.is_empty(), "Mali drop leaves no BO size accounting");
}

// ---------------------------------------------------------------------------
// Memory pressure: atlas LRU eviction, clear/reinsert, pending bounds
// ---------------------------------------------------------------------------

#[test]
fn sustained_atlas_eviction_clear_reinsert_and_text_painter_cache_stay_valid() {
    // Pure atlas LRU pressure with a bounded plane and drained pending queue.
    let mut atlas = GlyphAtlas::with_size(1, 2, 64, 64);
    let kind = AtlasKind::Polychrome;
    let pixels = vec![0x5Au8; 10 * 10 * 4];
    let max_tiles = (64 * 64) / (12 * 12);
    let mut peak_pending = 0usize;
    let mut peak_pending_bytes = 0usize;
    for i in 0..2000u32 {
        let key = GlyphKey::new(1, i, 8, kind);
        atlas.insert_with_evict(key, 10, 10, &pixels, &[]).expect("evicting insert");
        if i % 3 == 0 && i >= 5 {
            let _ = atlas.tile(&GlyphKey::new(1, i - 5, 8, kind));
        }
        peak_pending = peak_pending.max(atlas.pending_len());
        peak_pending_bytes = peak_pending_bytes.max(
            atlas.pending_uploads().iter().map(|upload| upload.bytes.len()).sum::<usize>(),
        );
        assert!(
            atlas.len() <= max_tiles,
            "atlas tile count {} exceeds plane area bound {max_tiles}",
            atlas.len()
        );
        if i % 8 == 7 {
            let drained = atlas.take_uploads();
            assert!(drained.len() <= 8);
            assert_eq!(atlas.pending_len(), 0);
        }
    }
    let drained = atlas.take_uploads();
    assert!(drained.len() < 8);
    assert_eq!(atlas.pending_len(), 0);
    assert!(atlas.stats().evictions > 0, "LRU eviction must occur under pressure");
    assert_eq!(atlas.stats().clears, 0, "LRU pressure must not clear the whole plane");
    assert!(peak_pending <= max_tiles.max(8));
    assert!(peak_pending_bytes <= max_tiles * 10 * 10 * 4);

    // Clear/reinsert and update paths drop queued uploads and stay bounded.
    atlas.clear_plane(kind);
    assert_eq!(atlas.len(), 0);
    assert_eq!(atlas.stats().clears, 1);
    let key = GlyphKey::new(2, 1, 8, kind);
    atlas.insert(key, 10, 10, &pixels).expect("insert before clear");
    assert!(atlas.pending_len() > 0);
    atlas.clear_plane(kind);
    assert_eq!(atlas.len(), 0);
    assert_eq!(atlas.pending_len(), 0, "clear_plane drops pending uploads");
    assert!(atlas.tile(&key).is_none());
    assert_eq!(atlas.stats().clears, 2);
    assert_eq!(atlas.stats().poly_clears, 2);
    let tile = atlas.insert(key, 10, 10, &pixels).expect("reinsert after clear");
    assert!(atlas.contains(&key));
    assert_eq!(atlas.take_uploads().len(), 1);
    let mut changed = pixels.clone();
    changed[17] = 0xFF;
    assert_eq_tile_same(atlas.update(key, &changed).expect("update"), tile);
    assert_eq!(atlas.take_uploads().len(), 1);
    assert_eq!(atlas.update(key, &changed).expect("same update"), tile);
    assert_eq!(atlas.pending_len(), 0, "unchanged update queues nothing");
    let patch = vec![0x33u8; 2 * 2 * 4];
    atlas.update_region(key, 3, 4, 2, 2, &patch).expect("region update");
    assert_eq!(atlas.take_uploads().len(), 1);
    assert_eq!(atlas.pending_len(), 0);
    atlas.clear_plane(kind);
    assert_eq!(atlas.len(), 0);
    assert_eq!(atlas.stats().clears, 3);

    // Shared TextPainter + small atlas: glyph tiles evicted or cleared
    // externally must be re-rasterized/reinserted, not drawn from stale cache.
    let shared = GlyphAtlas::shared_with_size(1, 2, 64, 64);
    let painter = shared_painter(&shared);
    let screen = rect(0, 0, 64, 48);
    let generation = painter.font_generation();
    let key_a = GlyphKey::new(generation, 'A' as u32, 1, AtlasKind::Monochrome);
    let key_b = GlyphKey::new(generation, 'B' as u32, 1, AtlasKind::Monochrome);

    let mut scene1 = Scene::new(screen);
    painter.begin_frame();
    painter.draw_text(&mut scene1, screen, 2, 2, "AB", Color::WHITE, 1);
    assert_eq!(glyph_sprites(&scene1).len(), 2);
    assert!(shared.borrow().contains(&key_a));
    assert!(shared.borrow().contains(&key_b));
    assert_eq!(shared.borrow_mut().take_uploads().len(), 2);
    let tile_a1 = glyph_sprites(&scene1)[0].tile;
    assert_eq!(shared.borrow().tile(&key_a), Some(tile_a1));

    let mut scene2 = Scene::new(screen);
    painter.begin_frame();
    painter.draw_text(&mut scene2, screen, 2, 2, "AB", Color::WHITE, 1);
    assert_eq!(shared.borrow().pending_len(), 0, "cached glyphs queue no uploads");
    assert_eq!(glyph_sprites(&scene2)[0].tile, tile_a1);

    // Evict the least-recently-used glyph (A) through LRU.
    assert!(shared.borrow().tile(&key_b).is_some());
    let _ = shared.borrow_mut().evict_lru(AtlasKind::Monochrome, 1, &[]);
    assert!(!shared.borrow().contains(&key_a), "A evicted from atlas");
    let mut scene3 = Scene::new(screen);
    painter.begin_frame();
    painter.draw_text(&mut scene3, screen, 2, 2, "AB", Color::WHITE, 1);
    let sprites3 = glyph_sprites(&scene3);
    assert_eq!(sprites3.len(), 2);
    assert!(
        shared.borrow().contains(&key_a),
        "TextPainter must reinsert evicted glyph A instead of drawing a stale tile"
    );
    let reinserted = shared.borrow().tile(&key_a).expect("A tile present");
    assert_eq!(sprites3[0].tile, reinserted, "sprite tile matches reinserted atlas tile");
    assert!(
        shared.borrow().pending_len() >= 1,
        "reinserted glyph must queue an atlas upload"
    );
    let uploads3 = shared.borrow_mut().take_uploads();
    assert!(uploads3.iter().any(|upload| upload.rect == reinserted.rect));
    assert_eq!(shared.borrow().pending_len(), 0);

    // External plane reset (e.g. fallback/reset path): every cached glyph is
    // re-rasterized and uploaded on the next frame.
    shared.borrow_mut().clear_plane(AtlasKind::Monochrome);
    assert_eq!(shared.borrow().len(), 0);
    let mut scene4 = Scene::new(screen);
    painter.begin_frame();
    painter.draw_text(&mut scene4, screen, 2, 2, "AB", Color::WHITE, 1);
    let sprites4 = glyph_sprites(&scene4);
    assert_eq!(sprites4.len(), 2);
    for (sprite, key) in sprites4.iter().zip([key_a, key_b]) {
        assert!(
            shared.borrow().contains(&key),
            "glyph {key:?} must be reinserted after clear_plane"
        );
        assert_eq!(shared.borrow().tile(&key), Some(sprite.tile));
    }
    assert_eq!(shared.borrow().pending_len(), 2, "both glyphs re-uploaded");
    let uploads4 = shared.borrow_mut().take_uploads();
    for upload in &uploads4 {
        assert_eq!(upload.kind, AtlasKind::Monochrome);
        assert!(sprites4.iter().any(|sprite| sprite.tile.rect == upload.rect));
    }
    assert_eq!(shared.borrow().pending_len(), 0);
    let mut scene5 = Scene::new(screen);
    painter.begin_frame();
    painter.draw_text(&mut scene5, screen, 2, 2, "AB", Color::WHITE, 1);
    assert_eq!(shared.borrow().pending_len(), 0, "post-reinsert cache is clean");
}

fn assert_eq_tile_same(a: AtlasTile, b: AtlasTile) {
    assert_eq!(a, b);
}

fn glyph_sprites(scene: &Scene) -> Vec<&r9_gpui::scene::MonochromeSprite> {
    scene
        .primitives()
        .iter()
        .filter_map(|primitive| match primitive {
            ScenePrimitive::MonochromeSprite(sprite) => Some(sprite),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Fallback, recovery, reset (Mali and V3D mocks)
// ---------------------------------------------------------------------------

struct SharedMaliFactory {
    device: Rc<RefCell<Box<dyn MaliDevice>>>,
    atlas: SharedGlyphAtlas,
}

impl GpuWindowFactory for SharedMaliFactory {
    fn create(
        &self,
        width: u32,
        height: u32,
    ) -> Result<Box<dyn ScenePresenter>, PresenterError> {
        Ok(Box::new(MaliPresenter::from_shared_with_atlas(
            Rc::clone(&self.device),
            width,
            height,
            Rc::clone(&self.atlas),
        )?))
    }
}

#[test]
fn sustained_fallback_and_recovery_preserve_complete_frames_and_bound_memory() {
    // Direct Mali presenter: failure, retry, display-release failure/recovery,
    // and device reset under a changing full-scene workload.
    let atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let (poly_tile, cursor_tile) = insert_scenario_tiles(&atlas);
    let painter = shared_painter(&atlas);
    let (device, state) = MockMaliDevice::new();
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
    let mali = MaliPresenter::from_shared_with_config_and_atlas(
        Rc::clone(&shared),
        128,
        96,
        MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
        Rc::clone(&atlas),
    )
    .expect("Mali presenter");
    let mut presenter = MeteredPresenter::new(mali, Rc::clone(&atlas));
    let mut desktop = SustainedDesktop::new(poly_tile, cursor_tile);
    let screen = rect(0, 0, 128, 96);
    let mut pipeline = FramePipeline::new();

    for frame in 0..12u64 {
        desktop.tick(frame);
        pipeline.request_frame();
        presenter.capture = true;
        pipeline
            .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
            .expect("frame")
            .expect("requested");
        let scene = presenter.take_captured().expect("captured");
        assert_mali_matches_oracle("Mali pre-failure frame", &state, &scene, 128, 96);
        assert_eq!(atlas.borrow().pending_len(), 0);
    }
    let bo_before = {
        let state = state.borrow();
        let bytes: usize = state.sizes.values().map(|&size| size as usize).sum();
        (bytes, state.sizes.len())
    };

    // Submit failure, then retry with the same state.
    desktop.tick(12);
    pipeline.request_frame();
    presenter.capture = true;
    state.borrow_mut().fail_submit = true;
    let err = pipeline
        .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
        .expect_err("submit failure must propagate");
    assert!(err.to_string().contains("mock submit failure"), "{err}");
    state.borrow_mut().fail_submit = false;
    assert_eq!(atlas.borrow().pending_len(), 0, "failed frame drains no pending leak");
    presenter.capture = true;
    pipeline.request_frame();
    pipeline
        .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
        .expect("recovery frame")
        .expect("requested");
    let scene = presenter.take_captured().expect("captured recovery");
    assert_mali_matches_oracle("Mali submit recovery frame", &state, &scene, 128, 96);
    assert_eq!(presenter.inner().stats().render_failures, 1);

    // Display release unavailable while all three targets are display-owned.
    state.borrow_mut().fail_display_release = true;
    desktop.tick(13);
    let layout = desktop.layout_frame(screen);
    let frame = r9_gpui::Prepaint::new(&layout)
        .with_text_painter(&painter)
        .build()
        .expect("prepaint")
        .into_scene();
    let err = presenter.inner_mut().render(&frame).expect_err("display release failure");
    assert!(err.to_string().contains("mali: display release fences unavailable"), "{err}");
    let ownership = presenter.inner().target_ownership();
    assert_eq!(
        ownership.iter().filter(|slot| slot.display_fence.is_some()).count(),
        3,
        "display-owned targets are not overwritten or released on failure"
    );
    state.borrow_mut().fail_display_release = false;
    let recovered = presenter.inner_mut().render(&frame).expect("display release recovery");
    assert!(recovered.uses_gpu());
    assert_mali_matches_oracle("Mali display-release recovery frame", &state, &frame, 128, 96);
    assert_eq!(atlas.borrow().pending_len(), 0);

    // Device reset seam keeps BO mappings and the next full frame valid.
    shared.borrow_mut().reset().expect("device reset");
    assert_eq!(state.borrow().reset_calls, 1);
    shared.borrow_mut().drain().expect("device drain");
    assert_eq!(state.borrow().drain_calls, 1);
    desktop.tick(14);
    let layout = desktop.layout_frame(screen);
    let scene_after_reset = r9_gpui::Prepaint::new(&layout)
        .with_text_painter(&painter)
        .build()
        .expect("prepaint")
        .into_scene();
    presenter.inner_mut().render(&scene_after_reset).expect("post-reset frame");
    assert_mali_matches_oracle("Mali post-reset frame", &state, &scene_after_reset, 128, 96);
    let bo_after = {
        let state = state.borrow();
        let bytes: usize = state.sizes.values().map(|&size| size as usize).sum();
        (bytes, state.sizes.len())
    };
    assert_eq!(bo_after, bo_before, "failure/reset paths do not leak or reallocate BOs");

    // R9Window fallback: Mali GPU frames, then submit failure switches to the
    // complete software path and drains the shared atlas on later text updates.
    let atlas2 = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let (poly2, cursor2) = insert_scenario_tiles(&atlas2);
    let painter2 = shared_painter(&atlas2);
    let (device2, state2) = MockMaliDevice::new();
    let shared2 = Rc::new(RefCell::new(Box::new(device2) as Box<dyn MaliDevice>));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(SharedMaliFactory {
        device: Rc::clone(&shared2),
        atlas: Rc::clone(&atlas2),
    });
    let surface = Rc::new(SustainedSurface::new(128, 96));
    let platform = R9Platform::with_parts(
        "p6-fallback",
        Rc::new(MockWsys::new()),
        surface.clone(),
        Some(factory),
        test_display(128, 96, 1.0),
    );
    let window =
        platform.open_window(WindowOptions::new("p6-fallback", 128, 96)).expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Venus);
    let mut desktop2 = SustainedDesktop::new(poly2, cursor2);
    let screen2 = rect(0, 0, 128, 96);
    for frame in 0..8u64 {
        desktop2.tick(frame);
        let layout = desktop2.layout_frame(screen2);
        let prepaint = r9_gpui::Prepaint::new(&layout)
            .with_text_painter(&painter2)
            .build()
            .expect("prepaint");
        let presented = window.draw_frame(&prepaint).expect("GPU window frame");
        assert!(!presented.software);
        assert_eq!(window.render_path(), WindowRenderPath::Venus);
        assert_eq!(atlas2.borrow().pending_len(), 0);
        {
            let state = state2.borrow();
            let pixels = render_mali_last_submit(&state);
            let expected = render_scene(prepaint.scene(), 128, 96);
            assert_frames_eq(&format!("window Mali frame {frame}"), &pixels, &expected);
        }
    }
    let submits_before_fallback = state2.borrow().submits.len();
    state2.borrow_mut().fail_submit = true;
    desktop2.tick(8);
    let layout = desktop2.layout_frame(screen2);
    let prepaint = r9_gpui::Prepaint::new(&layout)
        .with_text_painter(&painter2)
        .build()
        .expect("prepaint");
    let fallback = window.draw_frame(&prepaint).expect("fallback frame");
    assert!(fallback.software, "Mali submit failure falls back to software");
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
    assert!(!window.uses_gpu());
    assert_frames_eq(
        "window fallback complete frame",
        &surface.framebuffer(),
        &render_scene(prepaint.scene(), 128, 96),
    );
    assert_eq!(atlas2.borrow().pending_len(), 0, "fallback software drains shared atlas");

    for frame in 9..14u64 {
        desktop2.tick(frame);
        let layout = desktop2.layout_frame(screen2);
        let prepaint = r9_gpui::Prepaint::new(&layout)
            .with_text_painter(&painter2)
            .build()
            .expect("prepaint");
        let presented = window.draw_frame(&prepaint).expect("sticky software frame");
        assert!(presented.software);
        assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
        assert_frames_eq(
            &format!("window sticky software frame {frame}"),
            &surface.framebuffer(),
            &render_scene(prepaint.scene(), 128, 96),
        );
        assert_eq!(atlas2.borrow().pending_len(), 0, "software fallback drains uploads");
    }
    assert_eq!(
        state2.borrow().submits.len(),
        submits_before_fallback,
        "sticky software fallback must not submit more GPU work"
    );
    state2.borrow_mut().fail_submit = false;
    drop(window);
    assert!(state2.borrow().mem.is_empty(), "dropping window frees Mali BOs");
}

#[test]
fn sustained_v3d_packet_oracle_reset_and_recovery() {
    let atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let (poly_tile, cursor_tile) = insert_scenario_tiles(&atlas);
    let painter = shared_painter(&atlas);
    let (device, state) = MockV3dDevice::new();
    let v3d = V3dPresenter::with_shared_atlas(
        Box::new(device),
        96,
        64,
        Rc::clone(&atlas),
    )
    .expect("V3D presenter");
    let mut presenter = MeteredPresenter::new(v3d, Rc::clone(&atlas));
    let mut pipeline = FramePipeline::new();
    let mut desktop = SustainedDesktop::new(poly_tile, cursor_tile);
    let screen = rect(0, 0, 96, 64);

    for frame in 0..60u64 {
        desktop.tick(frame);
        if frame == 20 || frame == 40 {
            atlas.borrow_mut().clear_plane(AtlasKind::Monochrome);
        }
        pipeline.request_frame();
        let capture = frame % 15 == 0 || frame == 20 || frame == 21 || frame == 59;
        presenter.capture = capture;
        pipeline
            .run_scheduled(&desktop, screen, Some(&painter), &mut presenter)
            .expect("V3D frame")
            .expect("requested");
        assert_eq!(atlas.borrow().pending_len(), 0, "V3D drains shared atlas uploads");
        if capture {
            let scene = presenter.take_captured().expect("captured scene");
            assert_v3d_matches_oracle(
                &format!("V3D sustained frame {frame}"),
                &state,
                &scene,
                96,
                64,
            );
        }
    }
    let stats = presenter.inner().stats();
    assert_eq!(stats.frames_rendered, 60);
    assert_eq!(stats.render_failures, 0);
    assert!(stats.atlas_uploads > 0);
    assert!(stats.atlas_clears >= 2);
    assert_eq!(state.borrow().sizes.len(), 7, "V3D fixed BO set");

    // Submit failure, recovery, and device reset preserve the packet oracle.
    let bo_bytes_before: usize = state.borrow().sizes.values().map(|&s| s as usize).sum();
    desktop.tick(60);
    let scene = r9_gpui::Prepaint::new(&desktop.layout_frame(screen))
        .with_text_painter(&painter)
        .build()
        .expect("prepaint")
        .into_scene();
    state.borrow_mut().fail_submit = true;
    let err = presenter.inner_mut().render(&scene).expect_err("V3D submit failure");
    assert!(err.to_string().contains("mock v3d: submitted BO failure"), "{err}");
    assert_eq!(atlas.borrow().pending_len(), 0);
    state.borrow_mut().fail_submit = false;
    let recovered = presenter.inner_mut().render(&scene).expect("V3D retry");
    assert!(recovered.uses_gpu());
    assert_v3d_matches_oracle("V3D submit recovery frame", &state, &scene, 96, 64);

    let shared_v3d = presenter.inner().shared_device();
    shared_v3d.borrow_mut().reset().expect("V3D reset");
    assert_eq!(state.borrow().reset_calls, 1);
    desktop.tick(61);
    let scene = r9_gpui::Prepaint::new(&desktop.layout_frame(screen))
        .with_text_painter(&painter)
        .build()
        .expect("prepaint")
        .into_scene();
    presenter.inner_mut().render(&scene).expect("V3D post-reset frame");
    assert_v3d_matches_oracle("V3D post-reset frame", &state, &scene, 96, 64);
    let bo_bytes_after: usize = state.borrow().sizes.values().map(|&s| s as usize).sum();
    assert_eq!(bo_bytes_after, bo_bytes_before, "V3D failure/reset paths keep BO memory bounded");
    drop(presenter);
    assert!(state.borrow().sizes.is_empty(), "V3D drop frees all BOs");
    assert!(state.borrow().mem.is_empty());
}
