//! P0 full-scene contract and oracle tests.
//!
//! Test classes (no physical-hardware gate is run or claimed in P0):
//! - `[host mock]`: software surface, SharedDisplay/MockDraw, Mali/V3D
//!   presenters over mock devices, R9Platform/MockWsys, CompositionTracker.
//! - `[device-packet oracle]`: decoded MaliJob, V3D BCL/RCL, or Venus command
//!   stream/staging; these model device packets, not real GPU pixels.
//! - Physical hardware gates: none in P0 (Mali/V3D/Venus physical paths remain
//!   unverified pending hardware runs).
//!
//! Each test is labeled below with its class and expected P0 status.

mod full_scene_oracle;
mod mali_support;
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use r9_draw::{Color, Rectangle};
use r9_font::UiFont;
use r9_gpui::atlas::{AtlasKind, GlyphAtlas, GlyphKey};
use r9_gpui::composition::{CompositionLayer, CompositionModel, CompositionTracker};
use r9_gpui::mali::pipeline::{MALI_TEXTURE_MONO, pack_color};
use r9_gpui::scene::{
    MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow, Underline,
};
use r9_gpui::software::SharedDisplay;
use r9_gpui::text::TextPainter;
use r9_gpui::{
    GpuWindowFactory, MaliDevice, MaliPresenter, MaliWindowFactory, PrimitiveKind, R9Platform,
    SceneBatcher, ScenePipelines, ScenePresenter, SoftwareScenePresenter, SoftwareSurface,
    V3dDevice, V3dPresenter, V3dWindowFactory, VenusWindowFactory, WindowOptions,
    WindowRenderPath,
};
use r9_venus::GpuContext;

use full_scene_oracle::draw_server::{DrawServer, FrameUpload};
use full_scene_oracle::mali::{mali_draw_stream, render_mali_last_submit};
use full_scene_oracle::v3d::{self, MockV3dDevice, V3dShaderKind};
use full_scene_oracle::venus::{
    copy_buffer_to_image_count, decode_venus_stream, frame_encodes_background,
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

fn text_scene() -> (Scene, MonochromeSprite) {
    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    let painter = TextPainter::with_font(GlyphAtlas::with_size(1, 2, 1024, 1024), font);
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
    let actual: Vec<(OracleKind, Rectangle)> = draws
        .iter()
        .map(|draw| {
            (
                oracle_kind(draw.kind),
                draw.clip.expect("staged instance clip rectangle"),
            )
        })
        .collect();
    let expected = oracle_draws(&scene, 64, 64);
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

// [host mock] RED: TextPainter glyphs never upload into the presenter's Mali
// atlas BO.
#[test]
fn mali_presenter_receives_text_painter_glyph_atlas_upload() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("Mali presenter");
    state.borrow_mut().record_writes = true;
    let (scene, sprite) = text_scene();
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

// [host mock] RED: TextPainter glyphs never upload into the presenter's V3D
// atlas BO.
#[test]
fn v3d_presenter_receives_text_painter_glyph_atlas_upload() {
    let (device, state) = MockV3dDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("V3D presenter");
    state.borrow_mut().record_writes = true;
    let (scene, sprite) = text_scene();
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

// [device-packet oracle] RED: SceneBatcher stages atlas uploads but emits no
// copy/upload command in the Venus command stream.
#[test]
fn venus_scene_batcher_emits_atlas_upload_commands() {
    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("open mock Venus context");
    let mut atlas = GlyphAtlas::with_size(10, 20, 64, 64);
    let tile = atlas
        .insert(
            GlyphKey::new(1, 1, 8, AtlasKind::Monochrome),
            8,
            8,
            &[0x55; 64],
        )
        .expect("mono tile");
    let mut scene = Scene::new(SCREEN);
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(4, 4, 12, 12),
        tile,
        Color::WHITE,
    )));
    let mut batcher = SceneBatcher::new(scene.bounds);
    batcher.push_scene(&scene, &mut atlas).expect("push scene");
    assert_eq!(batcher.uploads().len(), 1);
    let frame = batcher
        .stage(&ctx, 99, &ScenePipelines::default(), 1, 1, 64, 64)
        .expect("stage scene");
    assert_eq!(frame.atlas_uploads.len(), 1);
    let packets = decode_venus_stream(frame.commands.as_bytes());
    let copies = copy_buffer_to_image_count(&packets);
    let staging = {
        let state = state.borrow();
        last_staging_bytes(&state)
    };
    assert!(
        copies > 0,
        "Venus SceneBatcher staged {} AtlasUpload(s) but emitted no upload/copy command in its {} packet command stream (staging {} bytes)",
        frame.atlas_uploads.len(),
        packets.len(),
        staging.len()
    );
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
    window.draw(&scene).expect("V3D frame 0");
    window.draw(&scene).expect("V3D frame 1");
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
    let gpu_va = frame.gpu_res_id.expect("V3D target GPU VA");
    assert!(
        gpu_va >= 0x2000_0000,
        "expected a V3D GPU VA target, got {gpu_va:#x}"
    );
    let commands = mock.commands_to(window.id());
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
    let res_id = frame.gpu_res_id.expect("Venus resource id");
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
