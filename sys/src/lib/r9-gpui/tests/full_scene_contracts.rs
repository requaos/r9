//! Full-scene contract and oracle tests (P0 contracts, P3 semantics).
//!
//! Test classes (no physical-hardware gate is run or claimed here):
//! - `[host mock]`: software surface, SharedDisplay/MockDraw, Mali/V3D
//!   presenters over mock devices, R9Platform/MockWsys, CompositionTracker.
//! - `[device-packet oracle]`: decoded MaliJob, V3D BCL/RCL, or Venus command
//!   stream/staging; these model device packets, not real GPU pixels.
//! - Physical hardware gates: none here (Mali/V3D/Venus physical paths remain
//!   unverified pending hardware runs; mocks are not hardware evidence).
//!
//! Each test is labeled below with its class.

mod full_scene_oracle;
mod mali_support;
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use r9_draw::{Color, Rectangle};
use r9_font::UiFont;
use r9_gpui::atlas::{AtlasKind, AtlasRect, AtlasUpload, GlyphAtlas, GlyphKey, SharedGlyphAtlas};
use r9_gpui::composition::{CompositionLayer, CompositionModel, CompositionTracker};
use r9_gpui::mali::pipeline::{MALI_TEXTURE_MONO, pack_color};
use r9_gpui::scene::{
    MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow, Underline,
};
use r9_gpui::software::SharedDisplay;
use r9_gpui::text::TextPainter;
use r9_gpui::{
    GpuWindowFactory, MaliDevice, MaliPresenter, MaliWindowFactory, Presentation, PrimitiveKind,
    R9Platform, SceneBatcher, SceneError, ScenePipelines, ScenePresenter, SoftwareScenePresenter,
    SoftwareSurface, V3dDevice, V3dPresenter, V3dWindowFactory, VenusScenePresenter,
    VenusWindowFactory, WindowOptions, WindowRenderPath,
};
use r9_venus::GpuContext;

use full_scene_oracle::draw_server::{DrawServer, FrameUpload};
use full_scene_oracle::mali::{mali_draw_stream, render_mali_last_submit};
use full_scene_oracle::v3d::{self, MockV3dDevice, V3dMockEvent, V3dShaderKind};
use full_scene_oracle::venus::{
    VenusPacket, copy_buffer_to_image_count, decode_venus_stream, frame_encodes_background,
    last_staging_bytes, venus_draw_stream,
};
use full_scene_oracle::{
    OracleKind, TestSurface, assert_draw_order, assert_frames_eq, oracle_draws, render_scene,
    tile,
};
use mali_support::MockMaliDevice;
use support::{MockDraw, MockGpu, MockWsys, display_with_draw, make_tile, test_display};

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 64, 64);
const COMPOSITION_SCREEN: Rectangle = Rectangle::from_coords(0, 0, 320, 240);

fn scene64(background: Color) -> Scene {
    let mut scene = Scene::new(SCREEN);
    scene.background = background;
    scene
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

fn mono(bounds: Rectangle, kind: AtlasKind, color: Color) -> ScenePrimitive {
    ScenePrimitive::MonochromeSprite(MonochromeSprite::new(bounds, make_tile(kind), color))
}

fn interleaved_scene() -> Scene {
    let mut scene = scene64(Color::rgba(5, 6, 7, 255));
    scene
        .push(quad(Rectangle::from_coords(4, 4, 20, 16), Color::RED))
        .push(shadow(
            Rectangle::from_coords(24, 4, 44, 20),
            Color::rgba(0, 0, 0, 128),
            0.0,
        ))
        .push(quad(Rectangle::from_coords(4, 24, 20, 36), Color::GREEN))
        .push(mono(
            Rectangle::from_coords(24, 24, 32, 32),
            AtlasKind::Monochrome,
            Color::WHITE,
        ))
        .push(quad(Rectangle::from_coords(40, 24, 60, 48), Color::BLUE));
    scene
}

fn oracle_kind(kind: PrimitiveKind) -> OracleKind {
    match kind {
        PrimitiveKind::Quad => OracleKind::Quad,
        PrimitiveKind::Shadow => OracleKind::Shadow,
        PrimitiveKind::MonochromeSprite => OracleKind::Mono,
        PrimitiveKind::PolychromeSprite => OracleKind::Poly,
        PrimitiveKind::Underline => OracleKind::Underline,
    }
}

fn render_shared_frame(
    presenter: &mut SoftwareScenePresenter,
    draw: &MockDraw,
    server: &mut DrawServer,
    offset: &mut usize,
    scene: &Scene,
) -> FrameUpload {
    presenter.render(scene).expect("shared display render");
    let bytes = draw.bytes();
    assert!(bytes.len() >= *offset, "MockDraw stream shrank");
    let upload = server.apply(&bytes[*offset..]);
    *offset = bytes.len();
    upload
}

fn text_scene(atlas: SharedGlyphAtlas) -> (Scene, MonochromeSprite) {
    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    let painter = TextPainter::with_shared_atlas_and_font(atlas, font);
    let mut scene = Scene::new(SCREEN);
    painter.begin_frame();
    painter.draw_text(&mut scene, SCREEN, 2, 2, "A", Color::WHITE, 1);
    let sprite = scene
        .primitives()
        .iter()
        .find_map(|primitive| match primitive {
            ScenePrimitive::MonochromeSprite(sprite) => Some(sprite.clone()),
            _ => None,
        })
        .expect("text painter emitted a glyph sprite");
    assert!(!sprite.mask.is_empty(), "glyph sprite has no coverage mask");
    assert!(sprite.mask.iter().any(|&byte| byte != 0), "glyph mask is blank");
    (scene, sprite)
}

fn v3d_uif_pixel_offset(cpp: u32, image_h: u32, x: u32, y: u32) -> u32 {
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

fn damage_covers(damage: &[Rectangle], rect: Rectangle) -> bool {
    damage.iter().any(|damage_rect| damage_rect.contains_rect(rect))
}

// ---------------------------------------------------------------------------
// Software background, removed content, empty scene, complete upload.
// ---------------------------------------------------------------------------

// [host mock] RED: SoftwareScenePresenter never clears Scene.background.
#[test]
fn software_presenter_renders_scene_background_on_empty_scene() {
    let surface = Rc::new(TestSurface::new(64, 64));
    let mut presenter = SoftwareScenePresenter::new(surface.clone(), 64, 64);
    let scene = scene64(Color::rgba(0x12, 0x34, 0x56, 255));
    presenter.render(&scene).expect("render empty scene");
    let expected = render_scene(&scene, 64, 64);
    assert_frames_eq(
        "software empty scene must clear the full target to Scene.background",
        &surface.framebuffer(),
        &expected,
    );
}

// [host mock] RED: stale software pixels survive after removing scene content.
#[test]
fn software_presenter_clears_removed_content_to_background() {
    let background = Color::rgba(0x12, 0x34, 0x56, 255);
    let surface = Rc::new(TestSurface::new(64, 64));
    let mut presenter = SoftwareScenePresenter::new(surface.clone(), 64, 64);

    let mut scene_a = scene64(background);
    scene_a.push(quad(Rectangle::from_coords(8, 8, 32, 32), Color::RED));
    presenter.render(&scene_a).expect("render scene A");

    let scene_b = scene64(background);
    presenter.render(&scene_b).expect("render empty scene B");

    let expected = render_scene(&scene_b, 64, 64);
    let actual = surface.framebuffer();
    assert_eq!(
        actual.pixel(10, 10),
        expected.pixel(10, 10),
        "software removed-content scene kept a stale primitive pixel at (10,10)"
    );
    assert_frames_eq(
        "software removed-content/empty frame must match full-frame background oracle",
        &actual,
        &expected,
    );
}

// [host mock] RED: SharedDisplay dirty-tile upload misses unchanged pixels and
// never reconstructs a complete frame for removed content.
#[test]
fn shared_display_removed_content_uploads_complete_frame_matching_oracle() {
    let background = Color::rgba(20, 30, 40, 255);
    let draw = MockDraw::new();
    let display = display_with_draw(draw.clone(), 128, 64);
    let surface: Rc<dyn SoftwareSurface> = Rc::new(SharedDisplay::new(display));
    let mut presenter = SoftwareScenePresenter::new(surface, 128, 64);
    let mut server = DrawServer::new(128, 64);
    let mut offset = 0usize;
    let bounds = Rectangle::from_coords(0, 0, 128, 64);

    let mut scene_a = Scene::new(bounds);
    scene_a.background = background;
    scene_a.push(quad(Rectangle::from_coords(8, 8, 40, 32), Color::RED));
    let _ = render_shared_frame(&mut presenter, &draw, &mut server, &mut offset, &scene_a);

    let mut scene_b = Scene::new(bounds);
    scene_b.background = background;
    let upload =
        render_shared_frame(&mut presenter, &draw, &mut server, &mut offset, &scene_b);
    assert!(
        upload.complete,
        "SharedDisplay removed-content frame uploaded only {}/{} screen pixels across {} flush(es) (dirty-tile partial upload, expected complete-frame upload)",
        upload.touched, upload.total, upload.flushes
    );
    let expected = render_scene(&scene_b, 128, 64);
    assert_frames_eq(
        "SharedDisplay displayed target after removed content must match full-frame oracle",
        &server.screen,
        &expected,
    );
}

// [host mock] RED: pointer-only/background upload is partial dirty tiles, not
// a complete frame.
#[test]
fn shared_display_pointer_only_update_uploads_complete_frame_matching_oracle() {
    let background = Color::rgba(20, 30, 40, 255);
    let draw = MockDraw::new();
    let display = display_with_draw(draw.clone(), 128, 64);
    let surface: Rc<dyn SoftwareSurface> = Rc::new(SharedDisplay::new(display));
    let mut presenter = SoftwareScenePresenter::new(surface, 128, 64);
    let mut server = DrawServer::new(128, 64);
    let mut offset = 0usize;
    let bounds = Rectangle::from_coords(0, 0, 128, 64);

    let mut scene_a = Scene::new(bounds);
    scene_a.background = background;
    scene_a.push(quad(Rectangle::from_coords(8, 8, 40, 32), Color::RED));
    let _ = render_shared_frame(&mut presenter, &draw, &mut server, &mut offset, &scene_a);

    let mut scene_b = Scene::new(bounds);
    scene_b.background = background;
    scene_b.push(quad(Rectangle::from_coords(80, 40, 86, 46), Color::WHITE));
    let upload =
        render_shared_frame(&mut presenter, &draw, &mut server, &mut offset, &scene_b);
    assert!(
        upload.complete,
        "SharedDisplay pointer-only frame uploaded only {}/{} screen pixels across {} flush(es) (dirty-tile partial upload, expected complete-frame upload)",
        upload.touched, upload.total, upload.flushes
    );
    let expected = render_scene(&scene_b, 128, 64);
    assert_frames_eq(
        "SharedDisplay pointer-only displayed target must match full-frame oracle",
        &server.screen,
        &expected,
    );
}

// ---------------------------------------------------------------------------
// Background/clear on every backend.
// ---------------------------------------------------------------------------

// [device-packet oracle] RED: SceneBatcher never encodes background/clear.
#[test]
fn venus_scene_batcher_encodes_scene_background_clear() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let mut atlas = GlyphAtlas::with_size(10, 20, 64, 64);
    let scene = scene64(Color::rgba(0x12, 0x34, 0x56, 255));
    let mut batcher = SceneBatcher::new(scene.bounds);
    batcher.push_scene(&scene, &mut atlas).expect("push empty scene");
    let frame = batcher
        .stage(&ctx, 99, &ScenePipelines::default(), 1, 1, 64, 64)
        .expect("stage empty scene");
    let packets = decode_venus_stream(frame.commands.as_bytes());
    let staging = {
        let state = state.borrow();
        last_staging_bytes(&state)
    };
    assert!(
        frame_encodes_background(
            &packets,
            frame.commands.as_bytes(),
            &staging,
            scene.bounds,
            scene.background,
        ),
        "Venus SceneBatcher frame does not encode Scene.background {:?} as a clear/background draw or colour command: {} draw call(s), {} packet(s), staging {} bytes",
        scene.background,
        batcher.total_instances(),
        packets.len(),
        staging.len()
    );
}

// [device-packet oracle] GREEN baseline: Mali job header carries the clear
// colour and decoded job pixels match the reference background.
#[test]
fn mali_job_header_and_pixels_match_scene_background() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 64, 64).expect("Mali presenter");
    let background = Color::rgba(0x12, 0x34, 0x56, 255);
    let scene = scene64(background);
    presenter.render(&scene).expect("render empty scene");
    let state = state.borrow();
    let (header, _draws) = mali_draw_stream(&state);
    assert_eq!(
        header.background,
        pack_color(background),
        "Mali job header background must clear Scene.background"
    );
    let pixel_oracle = render_mali_last_submit(&state);
    let expected = render_scene(&scene, 64, 64);
    assert_frames_eq(
        "Mali decoded header clear pixels must match reference background",
        &pixel_oracle,
        &expected,
    );
}

// [device-packet oracle] GREEN baseline: V3D RCL clear word matches background.
#[test]
fn v3d_rcl_clear_word_matches_scene_background() {
    let (device, state) = MockV3dDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 64, 64).expect("V3D presenter");
    let background = Color::rgba(0x12, 0x34, 0x56, 255);
    let scene = scene64(background);
    presenter.render(&scene).expect("render empty scene");
    let state = state.borrow();
    assert_eq!(state.submits.len(), 1);
    let clear = v3d::clear_word_for_submit(&state, 0).expect("RCL clear colour packet");
    assert_eq!(
        clear,
        v3d::clear_word(background),
        "V3D RCL clear word must match Scene.background"
    );
}

// ---------------------------------------------------------------------------
// Ordered interleaved primitives.
// ---------------------------------------------------------------------------

// [device-packet oracle] RED: SceneBatcher reorders interleaved families.
#[test]
fn venus_scene_batcher_preserves_interleaved_back_to_front_order() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let mut atlas = GlyphAtlas::with_size(10, 20, 64, 64);
    let scene = interleaved_scene();
    let mut batcher = SceneBatcher::new(scene.bounds);
    batcher.push_scene(&scene, &mut atlas).expect("push interleaved scene");
    let frame = batcher
        .stage(&ctx, 99, &ScenePipelines::default(), 1, 1, 64, 64)
        .expect("stage interleaved scene");
    let packets = decode_venus_stream(frame.commands.as_bytes());
    let staging = {
        let state = state.borrow();
        last_staging_bytes(&state)
    };
    let draws = venus_draw_stream(&packets, &staging);
    let background = draws.first().expect("first draw must be the background clear");
    assert_eq!(
        background.kind,
        PrimitiveKind::Quad,
        "background must be encoded as the first full-target Quad draw"
    );
    let background_bounds = background.bounds.expect("background quad bounds");
    assert!(
        background_bounds.min.x <= scene.bounds.min.x
            && background_bounds.min.y <= scene.bounds.min.y
            && background_bounds.max.x >= scene.bounds.max.x
            && background_bounds.max.y >= scene.bounds.max.y,
        "background quad {background_bounds:?} must cover the complete target {:?}",
        scene.bounds
    );
    assert_eq!(
        background.background_color,
        Some(scene.background),
        "first draw must clear to Scene.background"
    );
    let actual: Vec<(OracleKind, Rectangle)> = draws[1..]
        .iter()
        .map(|draw| {
            (
                oracle_kind(draw.kind),
                draw.clip.expect("staged instance clip rectangle"),
            )
        })
        .collect();
    let expected = oracle_draws(&scene, 64, 64);
    assert_eq!(
        actual.len(),
        expected.len(),
        "exactly the scene's primitives follow the background draw"
    );
    assert_draw_order("Venus SceneBatcher interleaved scene", &actual, &expected);
}

// [device-packet oracle] GREEN baseline: Mali emits interleaved draws in order
// with matching scissors.
#[test]
fn mali_job_preserves_interleaved_order_and_clips() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 64, 64).expect("Mali presenter");
    let scene = interleaved_scene();
    presenter.render(&scene).expect("render interleaved scene");
    let state = state.borrow();
    let (_header, draws) = mali_draw_stream(&state);
    let actual: Vec<(OracleKind, Rectangle)> =
        draws.iter().map(|draw| (draw.kind, draw.scissor)).collect();
    let expected = oracle_draws(&scene, 64, 64);
    assert_draw_order("Mali interleaved draw stream", &actual, &expected);
    let texture_kinds: Vec<u32> = draws
        .iter()
        .filter_map(|draw| draw.texture_kind)
        .collect();
    assert_eq!(texture_kinds, vec![MALI_TEXTURE_MONO]);
}

// [device-packet oracle] GREEN baseline: V3D BCL preserves interleaved order
// and clips.
#[test]
fn v3d_bcl_preserves_interleaved_order_and_clips() {
    let (device, state) = MockV3dDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 64, 64).expect("V3D presenter");
    let scene = interleaved_scene();
    presenter.render(&scene).expect("render interleaved scene");
    let state = state.borrow();
    let draws = v3d::draw_stream(&state, 0);
    let actual: Vec<(V3dShaderKind, Rectangle)> = draws
        .iter()
        .map(|draw| (draw.shader, draw.draw.clip))
        .collect();
    let expected: Vec<(V3dShaderKind, Rectangle)> = oracle_draws(&scene, 64, 64)
        .iter()
        .map(|draw| (V3dShaderKind::for_oracle(draw.kind), draw.clip))
        .collect();
    assert_eq!(
        actual, expected,
        "V3D BCL interleaved draw order/clips differ from back-to-front scene oracle"
    );
}

// ---------------------------------------------------------------------------
// Primitive clipping.
// ---------------------------------------------------------------------------

// [host mock] RED: SoftwareScenePresenter ignores Quad clip.
#[test]
fn software_presenter_honors_quad_clip() {
    let background = Color::rgba(1, 2, 3, 255);
    let surface = Rc::new(TestSurface::with_fill(64, 64, background));
    let mut presenter = SoftwareScenePresenter::new(surface.clone(), 64, 64);
    let mut scene = scene64(background);
    let mut clipped = Quad::new(Rectangle::from_coords(8, 8, 48, 48), Color::RED);
    clipped.clip = Rectangle::from_coords(16, 16, 32, 32);
    scene.push(ScenePrimitive::Quad(clipped));
    presenter.render(&scene).expect("render clipped quad");
    let expected = render_scene(&scene, 64, 64);
    assert_frames_eq("software Quad clip", &surface.framebuffer(), &expected);
}

// [host mock] RED: SoftwareScenePresenter ignores Underline clip.
#[test]
fn software_presenter_honors_underline_clip() {
    let background = Color::rgba(1, 2, 3, 255);
    let surface = Rc::new(TestSurface::with_fill(64, 64, background));
    let mut presenter = SoftwareScenePresenter::new(surface.clone(), 64, 64);
    let mut scene = scene64(background);
    let mut clipped = Underline::new(Rectangle::from_coords(4, 20, 60, 24), Color::GREEN, 4.0);
    clipped.clip = Rectangle::from_coords(10, 20, 40, 24);
    scene.push(ScenePrimitive::Underline(clipped));
    presenter.render(&scene).expect("render clipped underline");
    let expected = render_scene(&scene, 64, 64);
    assert_frames_eq("software Underline clip", &surface.framebuffer(), &expected);
}

// [host mock] RED: SoftwareScenePresenter ignores PolychromeSprite clip.
#[test]
fn software_presenter_honors_polychrome_sprite_clip() {
    let background = Color::rgba(1, 2, 3, 255);
    let surface = Rc::new(TestSurface::with_fill(64, 64, background));
    let mut presenter = SoftwareScenePresenter::new(surface.clone(), 64, 64);
    let mut scene = scene64(background);
    let mut sprite = PolychromeSprite::new(
        Rectangle::from_coords(8, 8, 48, 48),
        tile(AtlasKind::Polychrome, 1, 1, 8, 8),
    );
    sprite.clip = Rectangle::from_coords(16, 16, 32, 32);
    scene.push(ScenePrimitive::PolychromeSprite(sprite));
    presenter.render(&scene).expect("render clipped polychrome sprite");
    let expected = render_scene(&scene, 64, 64);
    assert_frames_eq("software PolychromeSprite clip", &surface.framebuffer(), &expected);
}

// [host mock] RED: SoftwareScenePresenter ignores Shadow clip.
#[test]
fn software_presenter_honors_shadow_clip() {
    let background = Color::rgba(1, 2, 3, 255);
    let surface = Rc::new(TestSurface::with_fill(64, 64, background));
    let mut presenter = SoftwareScenePresenter::new(surface.clone(), 64, 64);
    let mut scene = scene64(background);
    let mut clipped = Shadow::new(
        Rectangle::from_coords(8, 8, 48, 48),
        Color::rgba(0, 0, 0, 128),
        0.0,
    );
    clipped.clip = Rectangle::from_coords(16, 16, 32, 32);
    scene.push(ScenePrimitive::Shadow(clipped));
    presenter.render(&scene).expect("render clipped shadow");
    let expected = render_scene(&scene, 64, 64);
    assert_frames_eq("software Shadow clip", &surface.framebuffer(), &expected);
}

fn clipped_scene() -> Scene {
    let mut scene = scene64(Color::rgba(5, 6, 7, 255));
    let mut clipped_quad = Quad::new(Rectangle::from_coords(8, 8, 56, 48), Color::RED);
    clipped_quad.clip = Rectangle::from_coords(16, 12, 40, 36);
    scene.push(ScenePrimitive::Quad(clipped_quad));
    let mut clipped_shadow = Shadow::new(
        Rectangle::from_coords(20, 4, 52, 28),
        Color::rgba(0, 0, 0, 128),
        0.0,
    );
    clipped_shadow.clip = Rectangle::from_coords(28, 10, 44, 22);
    scene.push(ScenePrimitive::Shadow(clipped_shadow));
    let mut clipped_mono = MonochromeSprite::new(
        Rectangle::from_coords(4, 24, 24, 44),
        make_tile(AtlasKind::Monochrome),
        Color::WHITE,
    );
    clipped_mono.clip = Rectangle::from_coords(10, 28, 20, 40);
    scene.push(ScenePrimitive::MonochromeSprite(clipped_mono));
    let mut clipped_poly = PolychromeSprite::new(
        Rectangle::from_coords(28, 28, 56, 52),
        make_tile(AtlasKind::Polychrome),
    );
    clipped_poly.clip = Rectangle::from_coords(34, 36, 48, 48);
    scene.push(ScenePrimitive::PolychromeSprite(clipped_poly));
    let mut clipped_underline =
        Underline::new(Rectangle::from_coords(8, 52, 56, 58), Color::GREEN, 2.0);
    clipped_underline.clip = Rectangle::from_coords(10, 54, 40, 57);
    scene.push(ScenePrimitive::Underline(clipped_underline));
    scene
}

// [device-packet oracle] GREEN baseline: Mali scissors intersect bounds, clip
// and screen for every family.
#[test]
fn mali_job_clips_all_primitive_families() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 64, 64).expect("Mali presenter");
    let scene = clipped_scene();
    presenter.render(&scene).expect("render clipped scene");
    let state = state.borrow();
    let (_header, draws) = mali_draw_stream(&state);
    let actual: Vec<(OracleKind, Rectangle)> =
        draws.iter().map(|draw| (draw.kind, draw.scissor)).collect();
    let expected = oracle_draws(&scene, 64, 64);
    assert_draw_order("Mali primitive clips", &actual, &expected);
}

// [device-packet oracle] GREEN baseline: V3D BCL clip windows intersect
// bounds, clip and screen for every family.
#[test]
fn v3d_bcl_clips_all_primitive_families() {
    let (device, state) = MockV3dDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 64, 64).expect("V3D presenter");
    let scene = clipped_scene();
    presenter.render(&scene).expect("render clipped scene");
    let state = state.borrow();
    let draws = v3d::draw_stream(&state, 0);
    let actual: Vec<(V3dShaderKind, Rectangle)> = draws
        .iter()
        .map(|draw| (draw.shader, draw.draw.clip))
        .collect();
    let expected: Vec<(V3dShaderKind, Rectangle)> = oracle_draws(&scene, 64, 64)
        .iter()
        .map(|draw| (V3dShaderKind::for_oracle(draw.kind), draw.clip))
        .collect();
    assert_eq!(
        actual, expected,
        "V3D BCL primitive clip windows differ from bounds∩clip∩screen oracle"
    );
}

// [device-packet oracle] GREEN baseline: decode the submitted Mali job into
// pixels and compare every pixel with the reference renderer.
#[test]
fn mali_full_scene_pixel_oracle_matches_reference() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 64, 64).expect("Mali presenter");
    let mono_mask: Vec<u8> = (0..10 * 10).map(|i| [0u8, 64, 128, 255][i % 4]).collect();
    let mono_tile = presenter
        .atlas_mut()
        .insert(
            GlyphKey::new(1, 1, 10, AtlasKind::Monochrome),
            10,
            10,
            &mono_mask,
        )
        .expect("mono tile");
    let poly_pixels = vec![255u8; 12 * 12 * 4];
    let poly_tile = presenter
        .atlas_mut()
        .insert(
            GlyphKey::new(2, 2, 12, AtlasKind::Polychrome),
            12,
            12,
            &poly_pixels,
        )
        .expect("poly tile");

    let mut scene = scene64(Color::rgba(12, 34, 56, 255));
    scene
        .push(quad(Rectangle::from_coords(4, 4, 30, 24), Color::rgba(200, 100, 50, 255)))
        .push(shadow(
            Rectangle::from_coords(20, 20, 50, 44),
            Color::rgba(0, 0, 0, 128),
            0.0,
        ))
        .push(quad(Rectangle::from_coords(10, 10, 40, 40), Color::rgba(10, 200, 30, 128)))
        .push(ScenePrimitive::MonochromeSprite(
            MonochromeSprite::new(
                Rectangle::from_coords(30, 30, 40, 40),
                mono_tile,
                Color::WHITE,
            )
            .with_mask(mono_mask),
        ))
        .push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
            Rectangle::from_coords(48, 8, 60, 20),
            poly_tile,
        )))
        .push(underline(
            Rectangle::from_coords(2, 54, 60, 57),
            Color::rgba(0, 255, 0, 255),
            3.0,
        ));
    presenter.render(&scene).expect("render full oracle scene");
    let state = state.borrow();
    let pixels = render_mali_last_submit(&state);
    let expected = render_scene(&scene, 64, 64);
    assert_frames_eq(
        "Mali decoded job pixels must equal full-frame reference for all primitives",
        &pixels,
        &expected,
    );
}

// ---------------------------------------------------------------------------
// Shared text/presenter atlas identity and upload commands.
// ---------------------------------------------------------------------------

// [host mock] TextPainter and Mali presenter share one atlas handle, so
// rasterized glyph pixels upload into the presenter's mono atlas BO.
#[test]
fn mali_presenter_receives_text_painter_glyph_atlas_upload() {
    let (device, state) = MockMaliDevice::new();
    let atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let mut presenter = MaliPresenter::with_shared_atlas(Box::new(device), 1280, 720, atlas.clone())
        .expect("Mali presenter");
    assert!(Rc::ptr_eq(&presenter.shared_atlas(), &atlas), "presenter must keep the shared handle");
    state.borrow_mut().record_writes = true;
    let (scene, sprite) = text_scene(atlas);
    let frame = presenter.render(&scene).expect("render text scene");
    let state = state.borrow();
    let mono_id = state
        .sizes
        .iter()
        .find_map(|(&id, &size)| (size == 1024 * 1024).then_some(id))
        .expect("Mali mono atlas BO");
    let writes: Vec<_> = state.writes.iter().filter(|(id, _, _)| *id == mono_id).collect();
    assert!(
        !writes.is_empty(),
        "TextPainter glyph was not uploaded to Mali presenter mono atlas BO {mono_id}: frame reports {} atlas upload(s), shared atlas handle required",
        frame.atlas_uploads
    );
    let bo = state.mem.get(&mono_id).expect("Mali mono atlas memory");
    let rect = sprite.tile.rect;
    for y in 0..rect.height {
        for x in 0..rect.width {
            let off = ((rect.y + y) * 1024 + rect.x + x) as usize;
            let src = (y * rect.width + x) as usize;
            assert_eq!(
                bo[off], sprite.mask[src],
                "Mali presenter atlas pixel ({x},{y}) at tile ({},{}) does not match TextPainter glyph coverage",
                rect.x, rect.y
            );
        }
    }
}

// [host mock] TextPainter and V3D presenter share one atlas handle, so
// rasterized glyph pixels upload into the presenter's mono atlas BO.
#[test]
fn v3d_presenter_receives_text_painter_glyph_atlas_upload() {
    let (device, state) = MockV3dDevice::new();
    let atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let mut presenter = V3dPresenter::with_shared_atlas(Box::new(device), 1280, 720, atlas.clone())
        .expect("V3D presenter");
    assert!(Rc::ptr_eq(&presenter.shared_atlas(), &atlas), "presenter must keep the shared handle");
    state.borrow_mut().record_writes = true;
    let (scene, sprite) = text_scene(atlas);
    let frame = presenter.render(&scene).expect("render text scene");
    let state = state.borrow();
    let mono_id = state
        .sizes
        .iter()
        .find_map(|(&id, &size)| (size == 1024 * 1024).then_some(id))
        .expect("V3D mono atlas BO");
    let writes: Vec<_> = state.writes.iter().filter(|(id, _, _)| *id == mono_id).collect();
    assert!(
        !writes.is_empty(),
        "TextPainter glyph was not uploaded to V3D presenter mono atlas BO {mono_id}: frame reports {} atlas upload(s), shared atlas handle required",
        frame.atlas_uploads
    );
    let bo = state.mem.get(&mono_id).expect("V3D mono atlas memory");
    let rect = sprite.tile.rect;
    for y in 0..rect.height {
        for x in 0..rect.width {
            let off = v3d_uif_pixel_offset(1, 1024, rect.x + x, rect.y + y) as usize;
            let src = (y * rect.width + x) as usize;
            assert_eq!(
                bo[off], sprite.mask[src],
                "V3D presenter atlas pixel ({x},{y}) at tile ({},{}) does not match TextPainter glyph coverage",
                rect.x, rect.y
            );
        }
    }
}

// [device-packet oracle] Venus stages every pending AtlasUpload's pixels and
// emits one standard vkCmdCopyBufferToImage per upload, bracketed by transfer
// layout barriers, before rendering starts.
#[test]
fn venus_scene_batcher_emits_atlas_upload_commands() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let mut atlas = GlyphAtlas::with_size(10, 20, 64, 64);
    let mono_pixels: Vec<u8> = (0..64).map(|i| (i * 3 + 5) as u8).collect();
    let poly_pixels: Vec<u8> = (0..24).map(|i| (i * 7 + 1) as u8).collect();
    let mono_tile = atlas
        .insert(GlyphKey::new(1, 1, 8, AtlasKind::Monochrome), 8, 8, &mono_pixels)
        .expect("mono tile");
    let tail_pixels: Vec<u8> = (0..15).map(|i| (i * 11 + 9) as u8).collect();
    let tail_tile = atlas
        .insert(GlyphKey::new(1, 3, 8, AtlasKind::Monochrome), 5, 3, &tail_pixels)
        .expect("tail mono tile");
    let poly_tile = atlas
        .insert(GlyphKey::new(2, 2, 8, AtlasKind::Polychrome), 3, 2, &poly_pixels)
        .expect("poly tile");
    let mut scene = Scene::new(SCREEN);
    scene
        .push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
            Rectangle::from_coords(4, 4, 12, 12),
            mono_tile,
            Color::WHITE,
        )))
        .push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
            Rectangle::from_coords(16, 4, 22, 8),
            poly_tile,
        )))
        .push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
            Rectangle::from_coords(24, 4, 29, 7),
            tail_tile,
            Color::WHITE,
        )));
    let mut batcher = SceneBatcher::new(scene.bounds);
    batcher.push_scene(&scene, &mut atlas).expect("push scene");
    assert_eq!(batcher.uploads().len(), 3);
    let frame = batcher
        .stage(&ctx, 99, &ScenePipelines::default(), 1, 1, 64, 64)
        .expect("stage scene");
    assert_eq!(frame.atlas_uploads.len(), 3);
    assert_eq!(frame.upload_offsets.len(), 3);
    let packets = decode_venus_stream(frame.commands.as_bytes());
    let staging = {
        let state = state.borrow();
        last_staging_bytes(&state)
    };
    let staging_object = packets
        .iter()
        .find_map(|packet| match packet {
            VenusPacket::BindBlob { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .expect("staging blob bind packet");
    let begin_command_buffer = packets
        .iter()
        .position(|packet| matches!(packet, VenusPacket::BeginCommandBuffer(_)))
        .expect("begin command buffer packet");
    let begin_rendering = packets
        .iter()
        .position(|packet| matches!(packet, VenusPacket::BeginRendering { .. }))
        .expect("begin rendering packet");
    let barrier_indices: Vec<usize> = packets
        .iter()
        .enumerate()
        .filter_map(|(index, packet)| {
            matches!(packet, VenusPacket::PipelineBarrier { .. }).then_some(index)
        })
        .collect();
    let copy_indices: Vec<usize> = packets
        .iter()
        .enumerate()
        .filter_map(|(index, packet)| {
            matches!(packet, VenusPacket::CopyBufferToImage { .. }).then_some(index)
        })
        .collect();
    assert_eq!(copy_buffer_to_image_count(&packets), copy_indices.len());
    assert_eq!(
        copy_indices.len(),
        frame.atlas_uploads.len(),
        "one copy command per staged AtlasUpload"
    );
    assert_eq!(barrier_indices.len(), 2, "pre-copy and post-copy barriers");
    assert!(begin_command_buffer < barrier_indices[0]);
    assert_eq!(
        copy_indices,
        vec![barrier_indices[0] + 1, barrier_indices[0] + 2, barrier_indices[0] + 3],
        "copies immediately follow the pre-copy barrier in upload order"
    );
    assert_eq!(copy_indices[2] + 1, barrier_indices[1]);
    assert!(
        barrier_indices[1] < begin_rendering,
        "transfer barrier completes before rendering starts"
    );

    let barrier_images = [10u64, 20];
    match &packets[barrier_indices[0]] {
        VenusPacket::PipelineBarrier {
            command_buffer,
            src_stage,
            dst_stage,
            dependency_flags,
            memory_barrier_count,
            buffer_memory_barrier_count,
            image_barrier_count,
            image_barriers,
        } => {
            assert_eq!(*command_buffer, 1);
            assert_eq!(*src_stage, r9_venus::protocol::vk::PIPELINE_STAGE_TOP_OF_PIPE);
            assert_eq!(*dst_stage, r9_venus::protocol::vk::PIPELINE_STAGE_TRANSFER);
            assert_eq!(*dependency_flags, 0);
            assert_eq!((*memory_barrier_count, *buffer_memory_barrier_count), (0, 0));
            assert_eq!(*image_barrier_count, barrier_images.len() as u32);
            assert_eq!(image_barriers.len(), barrier_images.len());
            for (barrier, expected_image) in image_barriers.iter().zip(barrier_images) {
                assert_eq!(barrier.s_type, 45);
                assert_eq!(barrier.p_next, 0);
                assert_eq!(barrier.src_access, 0);
                assert_eq!(barrier.dst_access, r9_venus::protocol::vk::ACCESS_TRANSFER_WRITE);
                assert_eq!(barrier.old_layout, r9_venus::protocol::vk::IMAGE_LAYOUT_UNDEFINED);
                assert_eq!(
                    barrier.new_layout,
                    r9_venus::protocol::vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL
                );
                assert_eq!(barrier.src_queue_family, u32::MAX);
                assert_eq!(barrier.dst_queue_family, u32::MAX);
                assert_eq!(barrier.image, expected_image);
                assert_eq!(barrier.aspect_mask, r9_venus::protocol::vk::ASPECT_COLOR);
                assert_eq!((barrier.base_mip_level, barrier.level_count), (0, 1));
                assert_eq!((barrier.base_array_layer, barrier.layer_count), (0, 1));
            }
        }
        other => panic!("expected pre-copy barrier, got {other:?}"),
    }
    match &packets[barrier_indices[1]] {
        VenusPacket::PipelineBarrier {
            command_buffer,
            src_stage,
            dst_stage,
            dependency_flags,
            memory_barrier_count,
            buffer_memory_barrier_count,
            image_barrier_count,
            image_barriers,
        } => {
            assert_eq!(*command_buffer, 1);
            assert_eq!(*src_stage, r9_venus::protocol::vk::PIPELINE_STAGE_TRANSFER);
            assert_eq!(*dst_stage, r9_venus::protocol::vk::PIPELINE_STAGE_FRAGMENT_SHADER);
            assert_eq!(*dependency_flags, 0);
            assert_eq!((*memory_barrier_count, *buffer_memory_barrier_count), (0, 0));
            assert_eq!(*image_barrier_count, barrier_images.len() as u32);
            assert_eq!(image_barriers.len(), barrier_images.len());
            for (barrier, expected_image) in image_barriers.iter().zip(barrier_images) {
                assert_eq!(barrier.src_access, r9_venus::protocol::vk::ACCESS_TRANSFER_WRITE);
                assert_eq!(barrier.dst_access, r9_venus::protocol::vk::ACCESS_SHADER_READ);
                assert_eq!(
                    barrier.old_layout,
                    r9_venus::protocol::vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL
                );
                assert_eq!(
                    barrier.new_layout,
                    r9_venus::protocol::vk::IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
                );
                assert_eq!(barrier.image, expected_image);
            }
        }
        other => panic!("expected post-copy barrier, got {other:?}"),
    }

    let expected_images = [10u64, 10, 20];
    let expected_extents = [(8u32, 8u32), (5, 3), (3, 2)];
    let expected_bytes: [&[u8]; 3] = [&mono_pixels, &tail_pixels, &poly_pixels];
    for (index, upload) in frame.atlas_uploads.iter().enumerate() {
        let VenusPacket::CopyBufferToImage {
            command_buffer,
            buffer,
            image,
            dst_image_layout,
            region_count,
            regions,
        } = &packets[copy_indices[index]]
        else {
            panic!("expected copy packet at {}", copy_indices[index]);
        };
        assert_eq!(*command_buffer, 1);
        assert_eq!(*buffer, staging_object, "copy {index} names the bound staging object");
        assert_eq!(*image, upload.image, "copy {index} destination image");
        assert_eq!(*image, expected_images[index], "copy {index} destination image id");
        assert_eq!(*dst_image_layout, r9_venus::protocol::vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
        assert_eq!(*region_count, 1);
        assert_eq!(regions.len(), 1);
        let region = &regions[0];
        assert_eq!(region.buffer_offset, u64::from(frame.upload_offsets[index]));
        assert_eq!(region.buffer_row_length, upload.rect.width);
        assert_eq!(region.buffer_image_height, upload.rect.height);
        assert_eq!(region.aspect_mask, r9_venus::protocol::vk::ASPECT_COLOR);
        assert_eq!(region.mip_level, 0);
        assert_eq!(region.base_array_layer, 0);
        assert_eq!(region.layer_count, 1);
        assert_eq!(region.image_x, upload.rect.x as i32);
        assert_eq!(region.image_y, upload.rect.y as i32);
        assert_eq!(region.image_z, 0);
        assert_eq!(
            (region.extent_width, region.extent_height, region.extent_depth),
            (upload.rect.width, upload.rect.height, 1),
            "copy {index} extent matches the upload rect"
        );
        assert_eq!((region.extent_width, region.extent_height), expected_extents[index]);
        assert_eq!(upload.bytes, expected_bytes[index], "upload {index} pixel bytes");
        let offset = frame.upload_offsets[index] as usize;
        assert_eq!(offset % 4, 0, "upload {index} staging offset must be 4-byte aligned");
        assert_eq!(
            &staging[offset..offset + upload.bytes.len()],
            upload.bytes.as_slice(),
            "staging bytes at offset {offset} match upload {index}"
        );
    }
    let ordered_offsets = [288usize, 352, 368];
    let expected_offsets: Vec<usize> =
        frame.upload_offsets.iter().map(|offset| *offset as usize).collect();
    assert_eq!(expected_offsets, ordered_offsets, "uploads follow primitives in order");
    assert_eq!(
        frame.bytes_staged,
        288 + mono_pixels.len() + tail_pixels.len() + 1 + poly_pixels.len(),
        "background + primitive instances + 4-byte-aligned upload payloads"
    );
    assert_eq!(staging[367], 0, "one padding byte aligns the third upload to 4 bytes");
    assert!(
        state.borrow().blobs.contains_key(&frame.staging.gpu_res_id),
        "staging blob must stay alive in VenusFrame through completion"
    );
}

// [device-packet oracle] Multiple uploads into one atlas image carry distinct
// staged source offsets and adjacent/overlapping destination rectangles, with
// one transfer barrier pair for the image.
#[test]
fn venus_stage_encodes_overlapping_and_adjacent_uploads_to_same_image() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let mut batcher = SceneBatcher::new(SCREEN);
    let first: Vec<u8> = (0..15).map(|i| (i * 5 + 1) as u8).collect();
    let adjacent: Vec<u8> = (0..8).map(|i| (i * 9 + 2) as u8).collect();
    let overlapping: Vec<u8> = (0..8).map(|i| (i * 13 + 3) as u8).collect();
    let uploads = [
        (AtlasRect::new(3, 2, 5, 3), first.clone()),
        (AtlasRect::new(8, 2, 4, 2), adjacent.clone()),
        (AtlasRect::new(5, 3, 4, 2), overlapping.clone()),
    ];
    for (rect, bytes) in &uploads {
        batcher
            .push_upload(AtlasUpload {
                image: 10,
                kind: AtlasKind::Monochrome,
                rect: *rect,
                bytes: bytes.clone(),
            })
            .expect("valid upload");
    }
    let frame = batcher
        .stage(&ctx, 99, &ScenePipelines::default(), 1, 1, 64, 64)
        .expect("stage uploads");
    assert_eq!(frame.upload_offsets, vec![96, 112, 120]);
    let staging = {
        let state = state.borrow();
        last_staging_bytes(&state)
    };
    let packets = decode_venus_stream(frame.commands.as_bytes());
    let barriers: Vec<&VenusPacket> = packets
        .iter()
        .filter(|packet| matches!(packet, VenusPacket::PipelineBarrier { .. }))
        .collect();
    assert_eq!(barriers.len(), 2);
    for barrier in &barriers {
        let VenusPacket::PipelineBarrier { image_barrier_count, image_barriers, .. } = barrier
        else {
            unreachable!();
        };
        assert_eq!(*image_barrier_count, 1);
        assert_eq!(image_barriers.len(), 1);
        assert_eq!(image_barriers[0].image, 10);
    }
    let copies: Vec<&VenusPacket> = packets
        .iter()
        .filter(|packet| matches!(packet, VenusPacket::CopyBufferToImage { .. }))
        .collect();
    assert_eq!(copies.len(), uploads.len());
    for (index, ((rect, bytes), upload)) in uploads.iter().zip(&frame.atlas_uploads).enumerate() {
        let VenusPacket::CopyBufferToImage { image, regions, .. } = copies[index] else {
            unreachable!();
        };
        assert_eq!(*image, 10);
        assert_eq!(regions.len(), 1);
        let region = &regions[0];
        assert_eq!(region.buffer_offset, u64::from(frame.upload_offsets[index]));
        assert_eq!(region.buffer_row_length, rect.width);
        assert_eq!(region.buffer_image_height, rect.height);
        assert_eq!((region.image_x, region.image_y), (rect.x as i32, rect.y as i32));
        assert_eq!(
            (region.extent_width, region.extent_height, region.extent_depth),
            (rect.width, rect.height, 1)
        );
        let offset = frame.upload_offsets[index] as usize;
        assert_eq!(&staging[offset..offset + bytes.len()], bytes.as_slice());
        assert_eq!(&upload.bytes, bytes);
    }
    assert_eq!(staging[111], 0, "first upload padded to 4-byte boundary");
    assert_eq!(staging[96..111], first);
    assert_eq!(staging[112..120], adjacent);
    assert_eq!(staging[120..128], overlapping);
}

#[test]
fn venus_upload_validation_rejects_bad_rects_counts_and_overflow() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");

    let mut batcher = SceneBatcher::new(SCREEN);
    let invalid = [
        AtlasUpload {
            image: 10,
            kind: AtlasKind::Monochrome,
            rect: AtlasRect::new(0, 0, 0, 2),
            bytes: Vec::new(),
        },
        AtlasUpload {
            image: 10,
            kind: AtlasKind::Monochrome,
            rect: AtlasRect::new(0, 0, 2, 0),
            bytes: Vec::new(),
        },
        AtlasUpload {
            image: 10,
            kind: AtlasKind::Monochrome,
            rect: AtlasRect::new(0, 0, 4, 3),
            bytes: vec![0; 11],
        },
        AtlasUpload {
            image: 20,
            kind: AtlasKind::Polychrome,
            rect: AtlasRect::new(2, 3, 3, 2),
            bytes: vec![0; 20],
        },
    ];
    for upload in invalid {
        assert!(matches!(
            batcher.push_upload(upload),
            Err(SceneError::InvalidUpload(_))
        ));
    }
    assert!(batcher.uploads().is_empty());

    let coord_overflow = AtlasUpload {
        image: 10,
        kind: AtlasKind::Monochrome,
        rect: AtlasRect::new(i32::MAX as u32 - 1, 0, 2, 1),
        bytes: vec![7; 2],
    };
    assert_eq!(batcher.push_upload(coord_overflow), Err(SceneError::Overflow));
    let size_overflow = AtlasUpload {
        image: 20,
        kind: AtlasKind::Polychrome,
        rect: AtlasRect::new(0, 0, u32::MAX, u32::MAX),
        bytes: vec![0; 1],
    };
    assert_eq!(batcher.push_upload(size_overflow), Err(SceneError::Overflow));

    let mut too_many = SceneBatcher::new(SCREEN);
    for i in 0..650u32 {
        too_many
            .push_upload(AtlasUpload {
                image: 10,
                kind: AtlasKind::Monochrome,
                rect: AtlasRect::new(i % 64, 0, 1, 1),
                bytes: vec![i as u8],
            })
            .expect("tiny upload valid");
    }
    assert_eq!(
        too_many.stage(&ctx, 99, &ScenePipelines::default(), 1, 1, 64, 64).err(),
        Some(SceneError::Venus(r9_venus::VenusError::OutOfBounds)),
        "copy stream over 64 KiB must fail before submission"
    );
    assert!(state.borrow().cmd_bytes().is_empty());
}

// [device-packet oracle] The presenter remembers atlas image layouts across
// frames so partial updates preserve earlier tile contents.
#[test]
fn venus_presenter_tracks_atlas_layout_across_partial_updates() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let atlas = GlyphAtlas::shared_with_size(10, 20, 64, 64);
    let mut presenter = VenusScenePresenter::with_shared_atlas(
        Arc::clone(&ctx),
        64,
        64,
        ScenePipelines::default(),
        1,
        atlas.clone(),
    )
    .expect("Venus presenter");
    let key = GlyphKey::new(1, 1, 8, AtlasKind::Monochrome);
    let tile = atlas
        .borrow_mut()
        .insert(key, 4, 4, &[0x55; 16])
        .expect("tile");
    let mut scene = scene64(Color::BLACK);
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(4, 4, 8, 8),
        tile,
        Color::WHITE,
    )));
    let frame1 = presenter.render(&scene).expect("frame 1");
    assert_eq!(frame1.atlas_uploads, 1);
    let first_len = state.borrow().cmd_bytes().len();
    atlas
        .borrow_mut()
        .update_region(key, 1, 1, 2, 2, &[0x77; 4])
        .expect("partial update");
    let frame2 = presenter.render(&scene).expect("frame 2");
    assert_eq!(frame2.atlas_uploads, 1);
    let bytes = state.borrow().cmd_bytes();
    let packets = decode_venus_stream(&bytes[first_len..]);
    let pre = packets
        .iter()
        .find_map(|packet| match packet {
            VenusPacket::PipelineBarrier { src_stage, image_barriers, .. }
                if *src_stage == r9_venus::protocol::vk::PIPELINE_STAGE_TOP_OF_PIPE =>
            {
                Some(image_barriers)
            }
            _ => None,
        })
        .expect("frame 2 pre barrier");
    assert_eq!(pre.len(), 1);
    assert_eq!(
        pre[0].old_layout,
        r9_venus::protocol::vk::IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
        "partial update must preserve previous atlas tiles"
    );
    assert_eq!(
        pre[0].new_layout,
        r9_venus::protocol::vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL
    );
    let copy = packets
        .iter()
        .find_map(|packet| match packet {
            VenusPacket::CopyBufferToImage { regions, .. } => Some(regions),
            _ => None,
        })
        .expect("frame 2 copy");
    assert_eq!(copy.len(), 1);
    assert_eq!((copy[0].image_x, copy[0].image_y), (tile.rect.x as i32 + 1, tile.rect.y as i32 + 1));
    assert_eq!((copy[0].extent_width, copy[0].extent_height), (2, 2));
}

// [device-packet oracle] VenusScenePresenter renders a complete target with
// background first, ordered primitives, staged shared-atlas glyph uploads, and
// backend-tagged VenusResource presentation.
#[test]
fn venus_presenter_renders_complete_target_with_background_and_atlas_uploads() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let atlas = GlyphAtlas::shared_with_size(10, 20, 64, 64);
    let mut presenter = VenusScenePresenter::with_shared_atlas(
        Arc::clone(&ctx),
        64,
        64,
        ScenePipelines::default(),
        1,
        atlas.clone(),
    )
    .expect("Venus presenter");
    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    let painter = TextPainter::with_shared_atlas_and_font(atlas.clone(), font);
    let mut scene = scene64(Color::rgba(0x23, 0x45, 0x67, 255));
    scene.push(quad(Rectangle::from_coords(4, 4, 20, 16), Color::RED));
    painter.draw_text(&mut scene, SCREEN, 2, 2, "A", Color::WHITE, 1);
    let frame = presenter.render(&scene).expect("Venus frame");
    assert_eq!(
        frame.presentation,
        Presentation::VenusResource(presenter.target_resource())
    );
    assert_eq!(frame.atlas_uploads, 1);
    let command_bytes = state.borrow().cmd_bytes();
    let packets = decode_venus_stream(&command_bytes);
    let staging = {
        let state = state.borrow();
        last_staging_bytes(&state)
    };
    assert!(
        frame_encodes_background(
            &packets,
            &command_bytes,
            &staging,
            scene.bounds,
            scene.background,
        ),
        "Venus presenter frame must clear the complete target with Scene.background"
    );
    let draws = venus_draw_stream(&packets, &staging);
    assert_eq!(draws.first().map(|draw| draw.kind), Some(PrimitiveKind::Quad));
    assert_eq!(draws.first().and_then(|draw| draw.background_color), Some(scene.background));
    let actual: Vec<(OracleKind, Rectangle)> = draws[1..]
        .iter()
        .map(|draw| (oracle_kind(draw.kind), draw.bounds.expect("bounds")))
        .collect();
    let expected: Vec<(OracleKind, Rectangle)> = oracle_draws(&scene, 64, 64)
        .iter()
        .map(|draw| (draw.kind, draw.bounds))
        .collect();
    assert_eq!(
        actual, expected,
        "Venus presenter must preserve exact back-to-front primitive order after background"
    );
    let copies: Vec<&VenusPacket> = packets
        .iter()
        .filter(|packet| matches!(packet, VenusPacket::CopyBufferToImage { .. }))
        .collect();
    assert_eq!(copies.len(), 1);
    let expected_tile = scene
        .primitives()
        .iter()
        .find_map(|primitive| match primitive {
            ScenePrimitive::MonochromeSprite(sprite) => Some(sprite.tile),
            _ => None,
        })
        .expect("glyph sprite");
    let VenusPacket::CopyBufferToImage {
        buffer,
        image,
        dst_image_layout,
        region_count,
        regions,
        ..
    } = copies[0]
    else {
        unreachable!("filtered copy packets");
    };
    assert_eq!(*image, expected_tile.image, "copy targets the shared atlas image");
    assert_eq!(
        *dst_image_layout,
        r9_venus::protocol::vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL
    );
    assert_eq!(*region_count, 1);
    assert_eq!(regions.len(), 1);
    let region = &regions[0];
    assert_eq!(region.buffer_offset % 4, 0);
    assert_eq!(region.buffer_row_length, expected_tile.rect.width);
    assert_eq!(region.buffer_image_height, expected_tile.rect.height);
    assert_eq!((region.image_x, region.image_y), (expected_tile.rect.x as i32, expected_tile.rect.y as i32));
    assert_eq!(
        (region.extent_width, region.extent_height, region.extent_depth),
        (expected_tile.rect.width, expected_tile.rect.height, 1),
        "copy extent matches the glyph tile"
    );
    let copy_position = packets
        .iter()
        .position(|packet| matches!(packet, VenusPacket::CopyBufferToImage { .. }))
        .expect("copy position");
    let barrier_positions: Vec<usize> = packets
        .iter()
        .enumerate()
        .filter_map(|(index, packet)| {
            matches!(packet, VenusPacket::PipelineBarrier { .. }).then_some(index)
        })
        .collect();
    assert_eq!(barrier_positions.len(), 2);
    assert!(barrier_positions[0] < copy_position);
    assert!(copy_position < barrier_positions[1]);
    let begin_rendering = packets
        .iter()
        .position(|packet| matches!(packet, VenusPacket::BeginRendering { .. }))
        .expect("begin rendering");
    assert!(barrier_positions[1] < begin_rendering);
    let _ = buffer;
}

// [host mock] V3D waits the prior frame's fence synchronously before writing a
// later shared-atlas update into its atlas BO.
#[test]
fn v3d_synchronous_wait_precedes_shared_atlas_write() {
    let (device, state) = MockV3dDevice::new();
    let atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let mut presenter = V3dPresenter::with_shared_atlas(Box::new(device), 1280, 720, atlas.clone())
        .expect("V3D presenter");
    let screen = Rectangle::from_coords(0, 0, 1280, 720);
    let frame0 = presenter.render(&Scene::new(screen)).expect("frame 0");
    assert!(matches!(frame0.presentation, Presentation::V3dTarget { fence: 1, .. }));
    let tile = atlas
        .borrow_mut()
        .insert(GlyphKey::new(1, 1, 8, AtlasKind::Monochrome), 4, 4, &[0x33; 16])
        .expect("shared atlas tile");
    let mut scene = Scene::new(screen);
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(4, 4, 8, 8),
        tile,
        Color::WHITE,
    )));
    let frame1 = presenter.render(&scene).expect("frame 1 with shared-atlas upload");
    assert!(matches!(frame1.presentation, Presentation::V3dTarget { fence: 2, .. }));
    let st = state.borrow();
    let mono_id = st
        .sizes
        .iter()
        .find_map(|(&id, &size)| (size == 1024 * 1024).then_some(id))
        .expect("V3D mono atlas BO");
    let wait_pos = st
        .events
        .iter()
        .position(|event| *event == V3dMockEvent::Wait(1))
        .expect("prior frame fence wait");
    let write_pos = st
        .events
        .iter()
        .position(|event| *event == V3dMockEvent::WriteBo(mono_id))
        .expect("mono atlas BO write");
    assert!(
        wait_pos < write_pos,
        "wait_fence for the earlier in-flight frame must precede the shared-atlas write_bo: {:?}",
        st.events
    );
    assert_eq!(st.waited, vec![1, 2]);
}

// [host mock] One shared atlas handle connects TextPainter and every presenter
// (Mali, V3D, Venus) without independent atlas copies.
#[test]
fn text_painter_and_presenters_share_one_atlas_handle() {
    let (device, _state) = MockMaliDevice::new();
    let mali_atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let mali = MaliPresenter::with_shared_atlas(Box::new(device), 1280, 720, mali_atlas.clone())
        .expect("Mali presenter");
    assert!(Rc::ptr_eq(&mali.shared_atlas(), &mali_atlas));

    let (device, _state) = MockV3dDevice::new();
    let v3d_atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let v3d = V3dPresenter::with_shared_atlas(Box::new(device), 1280, 720, v3d_atlas.clone())
        .expect("V3D presenter");
    assert!(Rc::ptr_eq(&v3d.shared_atlas(), &v3d_atlas));

    let gpu = MockGpu::new();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let venus_atlas = GlyphAtlas::shared_with_size(10, 20, 64, 64);
    let venus = VenusScenePresenter::with_shared_atlas(
        Arc::clone(&ctx),
        64,
        64,
        ScenePipelines::default(),
        1,
        venus_atlas.clone(),
    )
    .expect("Venus presenter");
    assert!(Rc::ptr_eq(&venus.shared_atlas(), &venus_atlas));

    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    let painter = TextPainter::with_shared_atlas_and_font(mali_atlas.clone(), font);
    assert!(Rc::ptr_eq(&painter.shared_atlas(), &mali_atlas));
    let mut scene = Scene::new(SCREEN);
    painter.draw_text(&mut scene, SCREEN, 2, 2, "A", Color::WHITE, 1);
    assert!(mali_atlas.borrow().pending_len() > 0, "painter queues into shared atlas");
}

// ---------------------------------------------------------------------------
// R9Window presentation and identifier namespaces.
// ---------------------------------------------------------------------------

// [host mock] RED: native Mali already flips via device, yet R9Window also
// writes bind-gpu to wctl.
#[test]
fn mali_window_does_not_write_bind_gpu_after_native_flip() {
    let (device, mali_state) = MockMaliDevice::new();
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(MaliWindowFactory::new(shared));
    let mock = MockWsys::new();
    let surface: Rc<dyn SoftwareSurface> =
        Rc::new(display_with_draw(MockDraw::new(), 1280, 720));
    let platform = R9Platform::with_parts(
        "mali-window",
        Rc::new(mock.clone()),
        surface,
        Some(factory),
        test_display(1280, 720, 1.0),
    );
    let window = platform
        .open_window(WindowOptions::new("mali", 1280, 720))
        .expect("open window");
    assert_eq!(window.render_path(), WindowRenderPath::Venus);
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color::BLACK;
    let frame = window.draw(&scene).expect("Mali window frame");
    assert!(!frame.software);
    assert_eq!(
        mali_state.borrow().flips.len(),
        1,
        "native Mali should flip exactly once for one drawn frame"
    );
    let Presentation::MaliSlot { slot, fence } = frame.presentation else {
        panic!("expected backend-tagged MaliSlot presentation, got {:?}", frame.presentation);
    };
    assert_eq!(frame.fence, Some(fence));
    assert_eq!(mali_state.borrow().flips, vec![(slot, fence)]);
    let commands = mock.commands_to(window.id());
    assert!(
        !commands.iter().any(|command| command.contains("bind-gpu")),
        "native Mali already flipped on the device, but R9Window also wrote bind-gpu to wctl: {commands:?}"
    );
}

// [host mock] RED: native V3D flips once over two frames, yet R9Window also
// publishes bind-gpu.
#[test]
fn v3d_window_single_native_flip_without_bind_gpu() {
    let (device, v3d_state) = MockV3dDevice::new();
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn V3dDevice>));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(V3dWindowFactory::new(shared));
    let mock = MockWsys::new();
    let surface: Rc<dyn SoftwareSurface> =
        Rc::new(display_with_draw(MockDraw::new(), 1280, 720));
    let platform = R9Platform::with_parts(
        "v3d-window",
        Rc::new(mock.clone()),
        surface,
        Some(factory),
        test_display(1280, 720, 1.0),
    );
    let window = platform
        .open_window(WindowOptions::new("v3d", 1280, 720))
        .expect("open window");
    assert_eq!(window.render_path(), WindowRenderPath::Venus);
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color::BLACK;
    let frame0 = window.draw(&scene).expect("V3D frame 0");
    let frame1 = window.draw(&scene).expect("V3D frame 1");
    assert!(matches!(frame0.presentation, Presentation::V3dTarget { .. }));
    assert!(matches!(frame1.presentation, Presentation::V3dTarget { .. }));
    assert_eq!(
        v3d_state.borrow().flips,
        vec![true],
        "native V3D should perform exactly one flip across two alternating frames"
    );
    let commands = mock.commands_to(window.id());
    assert!(
        !commands.iter().any(|command| command.contains("bind-gpu")),
        "native V3D flipped on the device, but R9Window also published bind-gpu: {commands:?}"
    );
}

// [host mock] RED: V3D GPU VAs (0x20000000 range) are never valid Venus
// resource IDs and must not be written as bind-gpu.
#[test]
fn v3d_gpu_va_is_never_published_as_venus_resource_id() {
    let (device, _v3d_state) = MockV3dDevice::new();
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn V3dDevice>));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(V3dWindowFactory::new(shared));
    let mock = MockWsys::new();
    let surface: Rc<dyn SoftwareSurface> =
        Rc::new(display_with_draw(MockDraw::new(), 1280, 720));
    let platform = R9Platform::with_parts(
        "v3d-namespace",
        Rc::new(mock.clone()),
        surface,
        Some(factory),
        test_display(1280, 720, 1.0),
    );
    let window = platform
        .open_window(WindowOptions::new("v3d-ns", 1280, 720))
        .expect("open window");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color::BLACK;
    let frame = window.draw(&scene).expect("V3D frame");
    let Presentation::V3dTarget { target: gpu_va, fence } = frame.presentation else {
        panic!("expected V3dTarget presentation, got {:?}", frame.presentation);
    };
    assert_eq!(frame.fence, Some(fence));
    assert!(
        gpu_va >= 0x2000_0000,
        "expected a V3D GPU VA target, got {gpu_va:#x}"
    );
    let commands = mock.commands_to(window.id());
    assert!(
        !commands.iter().any(|command| command.contains("bind-gpu")),
        "V3D GPU VA {gpu_va:#x} must never be published via bind-gpu: {commands:?}"
    );
    for command in &commands {
        if let Some(rest) = command.strip_prefix("bind-gpu ") {
            let id: u32 = rest
                .split_ascii_whitespace()
                .next()
                .and_then(|word| word.parse().ok())
                .expect("bind-gpu resource id");
            assert!(
                !(0x2000_0000..0x3000_0000).contains(&id),
                "V3D GPU VA {id:#x} was published as a Venus resource id via wctl command {command:?}"
            );
        }
    }
}

// [host mock] GREEN baseline: Venus still publishes its resource id once.
#[test]
fn venus_window_still_writes_bind_gpu_once_for_venus_resource_id() {
    let mock = MockWsys::new();
    let gpu = MockGpu::new();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let factory = VenusWindowFactory::new(Arc::clone(&ctx), ScenePipelines::default(), 1);
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(factory);
    let surface: Rc<dyn SoftwareSurface> = Rc::new(display_with_draw(MockDraw::new(), 64, 64));
    let platform = R9Platform::with_parts(
        "venus-window",
        Rc::new(mock.clone()),
        surface,
        Some(factory),
        test_display(64, 64, 1.0),
    );
    let window = platform
        .open_window(WindowOptions::new("venus", 64, 64))
        .expect("open window");
    let mut scene = scene64(Color::BLACK);
    scene.push(quad(Rectangle::from_coords(4, 4, 32, 32), Color::RED));
    let frame = window.draw(&scene).expect("Venus window frame");
    let Presentation::VenusResource(res_id) = frame.presentation else {
        panic!("expected VenusResource presentation, got {:?}", frame.presentation);
    };
    assert!(res_id < 0x2000_0000, "mock Venus resource id {res_id:#x}");
    let bind_commands: Vec<String> = mock
        .commands_to(window.id())
        .into_iter()
        .filter(|command| command.starts_with("bind-gpu "))
        .collect();
    assert_eq!(
        bind_commands.len(),
        1,
        "Venus window must publish exactly one bind-gpu for its Venus resource id: {bind_commands:?}"
    );
    assert_eq!(
        bind_commands[0],
        r9_gpui::bind_gpu_command(res_id, 64, 64),
        "Venus bind-gpu command must name the Venus resource id"
    );
}

// ---------------------------------------------------------------------------
// CompositionLayer.revision misses.
// ---------------------------------------------------------------------------

// [host mock] RED: primitive colour change without bumping revision is missed.
#[test]
fn composition_tracker_detects_primitive_color_change_without_revision_bump() {
    let bounds = Rectangle::from_coords(20, 20, 120, 100);
    let mut layer = CompositionLayer::new(1, bounds);
    layer.push(quad(bounds, Color::RED));
    let mut model = CompositionModel::new(COMPOSITION_SCREEN);
    model.push_layer(layer);
    let mut tracker = CompositionTracker::with_default_policy(COMPOSITION_SCREEN);
    assert_eq!(tracker.update(&model), vec![COMPOSITION_SCREEN]);
    let layer = model.layers.first_mut().expect("layer");
    let ScenePrimitive::Quad(changed) = &mut layer.primitives[0] else {
        unreachable!()
    };
    changed.background = Color::GREEN;
    let damage = tracker.update(&model);
    assert!(
        damage_covers(&damage, bounds),
        "CompositionTracker missed primitive color change without revision bump: damage {damage:?} does not cover changed layer {bounds:?}"
    );
}

// [host mock] RED: primitive shadow change without bumping revision is missed.
#[test]
fn composition_tracker_detects_primitive_shadow_change_without_revision_bump() {
    let bounds = Rectangle::from_coords(20, 20, 120, 100);
    let mut layer = CompositionLayer::new(2, bounds);
    layer.push(shadow(bounds, Color::rgba(0, 0, 0, 128), 0.0));
    let mut model = CompositionModel::new(COMPOSITION_SCREEN);
    model.push_layer(layer);
    let mut tracker = CompositionTracker::with_default_policy(COMPOSITION_SCREEN);
    assert_eq!(tracker.update(&model), vec![COMPOSITION_SCREEN]);
    let layer = model.layers.first_mut().expect("layer");
    let ScenePrimitive::Shadow(changed) = &mut layer.primitives[0] else {
        unreachable!()
    };
    changed.color = Color::rgba(0, 0, 0, 220);
    let damage = tracker.update(&model);
    assert!(
        damage_covers(&damage, bounds),
        "CompositionTracker missed primitive shadow change without revision bump: damage {damage:?} does not cover changed layer {bounds:?}"
    );
}

// [host mock] Primitive geometry, tile, opacity, and mask content changes are
// fingerprinted without requiring a manual revision bump.
#[test]
fn composition_tracker_fingerprints_all_primitive_content_fields() {
    let bounds = Rectangle::from_coords(20, 20, 120, 100);
    let mono_prim = ScenePrimitive::MonochromeSprite(
        MonochromeSprite::new(
            Rectangle::from_coords(24, 24, 40, 40),
            make_tile(AtlasKind::Monochrome),
            Color::WHITE,
        )
        .with_mask(vec![0x11; 8 * 8]),
    );
    let poly_prim = ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(30, 30, 50, 50),
        make_tile(AtlasKind::Polychrome),
    ));
    let mut layer = CompositionLayer::new(4, bounds);
    layer.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(24, 24, 80, 60),
        Color::RED,
    )));
    let mut model = CompositionModel::new(COMPOSITION_SCREEN);
    model.push_layer(layer);
    let mut tracker = CompositionTracker::with_default_policy(COMPOSITION_SCREEN);
    assert_eq!(tracker.update(&model), vec![COMPOSITION_SCREEN]);

    let assert_damages = |tracker: &mut CompositionTracker, model: &CompositionModel, what: &str| {
        let damage = tracker.update(model);
        assert!(
            damage_covers(&damage, bounds),
            "CompositionTracker missed {what} change without revision bump: {damage:?}"
        );
    };

    // Geometry/corner/edit fields on a Quad.
    if let ScenePrimitive::Quad(q) = &mut model.layers[0].primitives[0] {
        q.bounds = Rectangle::from_coords(28, 24, 84, 64);
    } else {
        unreachable!()
    }
    assert_damages(&mut tracker, &model, "quad geometry");

    // Replace the primitive with a mask sprite, then mutate mask, colour, tile.
    model.layers[0].primitives = vec![mono_prim];
    assert_damages(&mut tracker, &model, "primitive replacement");
    if let ScenePrimitive::MonochromeSprite(sprite) = &mut model.layers[0].primitives[0] {
        sprite.mask[3] = 0xFF;
    } else {
        unreachable!()
    }
    assert_damages(&mut tracker, &model, "monochrome mask");
    if let ScenePrimitive::MonochromeSprite(sprite) = &mut model.layers[0].primitives[0] {
        sprite.color = Color::rgba(255, 128, 0, 255);
    } else {
        unreachable!()
    }
    assert_damages(&mut tracker, &model, "monochrome colour");
    if let ScenePrimitive::MonochromeSprite(sprite) = &mut model.layers[0].primitives[0] {
        sprite.tile.rect.x += 4;
    } else {
        unreachable!()
    }
    assert_damages(&mut tracker, &model, "atlas tile");

    // Polychrome opacity/tile changes.
    model.layers[0].primitives = vec![poly_prim];
    assert_damages(&mut tracker, &model, "polychrome replacement");
    if let ScenePrimitive::PolychromeSprite(sprite) = &mut model.layers[0].primitives[0] {
        sprite.opacity = 0.25;
    } else {
        unreachable!()
    }
    assert_damages(&mut tracker, &model, "polychrome opacity");
    if let ScenePrimitive::PolychromeSprite(sprite) = &mut model.layers[0].primitives[0] {
        sprite.tile.rect.y += 8;
    } else {
        unreachable!()
    }
    assert_damages(&mut tracker, &model, "polychrome tile");
    assert_eq!(model.layers[0].revision, 0, "no manual revision bump was used");
}
