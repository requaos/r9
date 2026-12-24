mod support;

use r9_draw::{Color, Rectangle};
use r9_gpui::{
    AtlasError, AtlasKind, GlyphAtlas, GlyphKey, MonochromeSprite, PolychromeSprite, Quad, Scene,
    SceneBatcher, ScenePipelines, ScenePrimitive, Shadow, Underline,
};
use r9_venus::GpuContext;
use support::{MockGpu, make_tile};

fn scene_with_all() -> Scene {
    let bounds = Rectangle::from_coords(0, 0, 64, 64);
    let mut scene = Scene::new(bounds);
    scene.background = Color::WHITE;
    scene
        .push(ScenePrimitive::Quad(Quad::new(bounds, Color::RED)))
        .push(ScenePrimitive::Shadow(Shadow::new(bounds, Color::BLACK, 4.0)))
        .push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
            Rectangle::from_coords(1, 1, 9, 9),
            make_tile(AtlasKind::Monochrome),
            Color::WHITE,
        )))
        .push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
            Rectangle::from_coords(9, 1, 17, 9),
            make_tile(AtlasKind::Polychrome),
        )))
        .push(ScenePrimitive::Underline(Underline::new(
            Rectangle::from_coords(1, 60, 63, 62),
            Color::GREEN,
            2.0,
        )));
    scene
}

#[test]
fn glyph_atlas_places_deduplicates_and_refuses_overflow() {
    let mut atlas = GlyphAtlas::with_size(10, 20, 16, 16);
    let key = GlyphKey::new(1, 42, 12, AtlasKind::Monochrome);
    let pixels = vec![0xAA; 4 * 4];
    let first = atlas.insert(key, 4, 4, &pixels).expect("tile");
    let second = atlas.insert(key, 4, 4, &pixels).expect("same tile");
    assert_eq!(first, second);
    assert_eq!(first.image, 10);
    assert_eq!(first.rect, r9_gpui::AtlasRect::new(1, 1, 4, 4));
    assert_eq!(atlas.pending_len(), 1);
    assert_eq!(atlas.len(), 1);

    let poly = GlyphKey::new(1, 7, 12, AtlasKind::Polychrome);
    let tile = atlas.insert(poly, 2, 2, &[0x11; 16]).expect("poly tile");
    assert_eq!(tile.image, 20);
    assert_eq!(atlas.take_uploads().len(), 2);

    assert_eq_err(
        atlas.insert(GlyphKey::new(2, 1, 12, AtlasKind::Monochrome), 2, 2, &[0; 3]),
        AtlasError::InvalidPixels { expected: 4, actual: 3 },
    );
}

fn assert_eq_err(left: Result<r9_gpui::AtlasTile, AtlasError>, right: AtlasError) {
    assert_eq!(left.unwrap_err(), right);
}

#[test]
fn atlas_reports_exhaustion_on_a_small_plane() {
    let mut atlas = GlyphAtlas::with_size(1, 2, 8, 8);
    let err =
        atlas.insert(GlyphKey::new(0, 0, 8, AtlasKind::Monochrome), 8, 8, &[0; 64]).unwrap_err();
    assert_eq!(err, AtlasError::Exhausted);
}

#[test]
fn scene_batcher_packs_all_five_families_and_stages_venus() {
    let mut atlas = GlyphAtlas::with_size(10, 20, 64, 64);
    let mono =
        atlas.insert(GlyphKey::new(1, 1, 12, AtlasKind::Monochrome), 8, 8, &[0x55; 64]).unwrap();
    let poly =
        atlas.insert(GlyphKey::new(1, 2, 12, AtlasKind::Polychrome), 2, 2, &[0x22; 16]).unwrap();

    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 64, 64));
    let bounds = scene.bounds;
    scene
        .push(ScenePrimitive::Quad(Quad::new(bounds, Color::RED)))
        .push(ScenePrimitive::Shadow(Shadow::new(bounds, Color::BLACK, 3.0)))
        .push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
            Rectangle::from_coords(1, 1, 9, 9),
            mono,
            Color::WHITE,
        )))
        .push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
            Rectangle::from_coords(9, 1, 11, 3),
            poly,
        )))
        .push(ScenePrimitive::Underline(Underline::new(
            Rectangle::from_coords(1, 60, 63, 62),
            Color::GREEN,
            1.0,
        )));

    let mut batcher = SceneBatcher::new(scene.bounds);
    batcher.push_scene(&scene, &mut atlas).unwrap();
    assert_eq!(batcher.total_instances(), 5);
    assert_eq!(batcher.uploads().len(), 2);
    let batches = batcher.batches();
    assert_eq!(batches.len(), 5);
    assert_eq!(batches[0].bytes.len(), 96);
    assert_eq!(batches[1].bytes.len(), 64);
    assert_eq!(batches[2].bytes.len(), 64);
    assert_eq!(batches[3].bytes.len(), 64);
    assert_eq!(batches[4].bytes.len(), 64);

    let gpu = MockGpu::new();
    let state = gpu.shared();
    let ctx = GpuContext::open(gpu).expect("gpu context");
    let frame = batcher.stage(&ctx, 99, &ScenePipelines::default(), 1, 1, 64, 64).expect("frame");
    assert_eq!(frame.target, 99);
    assert_eq!(frame.instances, 5);
    assert_eq!(frame.draw_calls.len(), 6, "background quad + five family runs");
    assert_eq!(frame.draw_calls[0].byte_offset, 0);
    assert_eq!(frame.draw_calls[0].instances, 1);
    assert_eq!(frame.bytes_staged, 448 + 64 + 16);
    assert_eq!(frame.upload_offsets.len(), 2);
    assert_eq!(frame.atlas_uploads.len(), 2);
    assert_eq!(frame.fence, 1);
    assert_eq!(frame.staging.size_bytes, 4096);
    assert!(frame.commands.command_count() >= 15);
    frame.wait(&ctx).expect("fence wait");

    let state = state.borrow();
    assert_eq!(state.fence_completed, 1);
    assert_eq!(state.fence_last, 1);
    let header = r9_venus::wire::parse_header(&state.cmd_bytes()).expect("header");
    assert_eq!(header.cmd_type, r9_venus::wire::VN_CMD_BIND_IMAGE_MEMORY_BLOB_R9);
}

#[test]
fn scene_with_all_primitives_has_stable_instance_encoding() {
    let mut batcher = SceneBatcher::new(Rectangle::from_coords(0, 0, 64, 64));
    let scene = scene_with_all();
    for primitive in scene.primitives() {
        batcher.push(primitive);
    }
    assert_eq!(batcher.total_instances(), 5);
    assert_eq!(batcher.batches().iter().map(|batch| batch.instances).sum::<u32>(), 5);
    assert_eq!(batcher.batches()[0].bytes.len(), 96);
    assert_eq!(batcher.batches()[3].bytes.len(), 64);
}

#[test]
fn scene_batcher_merges_consecutive_runs_without_reordering_families() {
    let bounds = Rectangle::from_coords(0, 0, 64, 64);
    let mut batcher = SceneBatcher::new(bounds);
    let rect = Rectangle::from_coords(1, 1, 9, 9);
    batcher.push(&ScenePrimitive::Quad(Quad::new(rect, Color::RED)));
    batcher.push(&ScenePrimitive::Shadow(Shadow::new(rect, Color::BLACK, 0.0)));
    batcher.push(&ScenePrimitive::Quad(Quad::new(rect, Color::GREEN)));
    batcher.push(&ScenePrimitive::Quad(Quad::new(rect, Color::BLUE)));
    let kinds: Vec<_> = batcher.batches().iter().map(|batch| batch.kind).collect();
    assert_eq!(
        kinds,
        vec![
            r9_gpui::PrimitiveKind::Quad,
            r9_gpui::PrimitiveKind::Shadow,
            r9_gpui::PrimitiveKind::Quad,
        ],
        "a family change starts a new batch; consecutive quads share one"
    );
    assert_eq!(batcher.batches()[0].instances, 1);
    assert_eq!(batcher.batches()[1].instances, 1);
    assert_eq!(batcher.batches()[2].instances, 2);
    assert_eq!(batcher.batches()[2].bytes.len(), 2 * 96);
    assert_eq!(batcher.total_instances(), 4);

    let gpu = MockGpu::new();
    let ctx = GpuContext::open(gpu).expect("gpu context");
    let frame = batcher
        .stage(&ctx, 77, &ScenePipelines::default(), 1, 1, 64, 64)
        .expect("frame");
    let pipelines: Vec<_> = frame.draw_calls.iter().map(|call| call.pipeline).collect();
    let defaults = ScenePipelines::default();
    assert_eq!(
        pipelines,
        vec![defaults.quad, defaults.quad, defaults.shadow, defaults.quad],
        "background quad, then the scene's batches in order"
    );
    let offsets: Vec<_> = frame.draw_calls.iter().map(|call| call.byte_offset).collect();
    assert_eq!(offsets, vec![0, 96, 192, 256]);
    assert_eq!(frame.draw_calls[0].instances, 1, "background quad first");
    assert_eq!(frame.draw_calls[3].instances, 2, "consecutive quads batched");
}
