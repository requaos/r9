mod mali_support;
mod support;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::atlas::{AtlasKind, GlyphKey};
use r9_gpui::presenter::PresenterCapabilities;
use r9_gpui::scene::{
    MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow, Underline,
};
use r9_gpui::{
    GpuWindowFactory, MaliBo, MaliDevice, MaliDeviceInfo, MaliPresenter, MaliPresenterStats,
    MaliStats, MaliTextureFormat, MaliWindowFactory, Presentation, PresenterError, R9Platform,
    ScenePresenter, SwapchainSlotState, WindowOptions, WindowRenderPath, mali_available,
};

use mali_support::{JobCmd, MockMaliDevice, MockMaliEvent, MockMaliState, decode_job, test_scene};
use r9_gpui::mali::pipeline::{
    MALI_JOB_HEADER_WORDS, MALI_PIPELINES, MALI_TEXTURE_MONO, MALI_TEXTURE_POLY, MaliBlendFactor,
    MaliBlendState, MaliPipelineDescriptor, MaliPipelineKind, pack_color, pipeline_table_bytes,
};

const MONO_PIXELS: [u8; 4] = [0x40, 0x80, 0xc0, 0xff];
const POLY_PIXELS: [u8; 16] = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];

struct DrawState<'a> {
    pipeline: u32,
    scissor: (u32, u32, u32, u32),
    enabled: bool,
    factors: (u32, u32, u32, u32),
    draw: &'a JobCmd,
}

fn draw_states(cmds: &[JobCmd]) -> Vec<DrawState<'_>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < cmds.len() {
        if matches!(cmds[i], JobCmd::End) {
            assert_eq!(i + 1, cmds.len(), "END must be last");
            break;
        }
        assert!(i + 4 <= cmds.len(), "truncated draw group: {cmds:?}");
        let JobCmd::SetPipeline(pipeline) = cmds[i] else {
            panic!("expected SET_PIPELINE at {i}: {cmds:?}");
        };
        let JobCmd::SetScissor(x, y, w, h) = cmds[i + 1] else {
            panic!("expected SET_SCISSOR at {}: {cmds:?}", i + 1);
        };
        let JobCmd::SetBlend(enabled, cs, cd, as_, ad) = cmds[i + 2] else {
            panic!("expected SET_BLEND at {}: {cmds:?}", i + 2);
        };
        let draw = &cmds[i + 3];
        assert!(
            matches!(draw, JobCmd::DrawSolid { .. } | JobCmd::DrawTextured { .. }),
            "expected DRAW at {}: {cmds:?}",
            i + 3
        );
        out.push(DrawState {
            pipeline,
            scissor: (x, y, w, h),
            enabled,
            factors: (cs, cd, as_, ad),
            draw,
        });
        i += 4;
    }
    out
}

fn draws(cmds: &[JobCmd]) -> usize {
    cmds.iter()
        .filter(|cmd| matches!(cmd, JobCmd::DrawSolid { .. } | JobCmd::DrawTextured { .. }))
        .count()
}

fn submit_job(state: &Rc<RefCell<MockMaliState>>) -> r9_gpui::mali::pipeline::MaliJob {
    state.borrow().submits.last().expect("submit").job.clone()
}

#[test]
fn mali_presenter_renders_textured_scene_with_shadows_and_blending() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    assert!(presenter.uses_gpu());
    assert_eq!(presenter.capabilities(), PresenterCapabilities::ALL);
    assert_eq!(presenter.target_resource(), 2);

    {
        let st = state.borrow();
        assert_eq!(
            st.allocs,
            vec![(4096, 64), (1280 * 720 * 4, 64), (1024 * 1024, 64), (4 * 1024 * 1024, 64),]
        );
    }

    let mono = presenter
        .atlas_mut()
        .insert(GlyphKey::new(1, 65, 16, AtlasKind::Monochrome), 2, 2, &MONO_PIXELS)
        .expect("mono glyph");
    let poly = presenter
        .atlas_mut()
        .insert(GlyphKey::new(2, 66, 16, AtlasKind::Polychrome), 2, 2, &POLY_PIXELS)
        .expect("poly glyph");
    let scene = test_scene(mono, poly);
    state.borrow_mut().record_writes = true;

    let frame = presenter.render(&scene).expect("frame 0");
    assert!(!frame.software);
    assert!(frame.uses_gpu());
    assert_eq!(frame.presentation, Presentation::MaliSlot { slot: 2, fence: 1 });
    assert_eq!(frame.width, 1280);
    assert_eq!(frame.height, 720);
    assert_eq!(frame.fence, Some(1));
    assert_eq!(frame.primitives, 6);
    assert_eq!(frame.draw_calls, 12);
    assert_eq!(frame.atlas_uploads, 2);

    let st = state.borrow();
    assert_eq!(st.submits.len(), 1);
    let submit = &st.submits[0];
    assert_eq!(submit.target, MaliBo { id: 2, size: 1280 * 720 * 4 });
    let write_ids: Vec<u32> = submit.write_bos.iter().map(|bo| bo.id).collect();
    assert_eq!(write_ids, vec![1, 3, 4], "first frame syncs pipeline and both atlases");
    assert_eq!(st.waited, vec![1]);
    assert_eq!(st.flips, vec![(2, 1)]);

    let (header, cmds) = decode_job(&submit.job);
    assert_eq!(header.width, 1280);
    assert_eq!(header.height, 720);
    assert_eq!(header.background, pack_color(scene.background));
    assert_eq!(header.pipeline_table, 1);
    assert_eq!(header.mono_atlas, 3);
    assert_eq!(header.poly_atlas, 4);
    assert_eq!(header.target, 2);
    assert_eq!(draws(&cmds), 12);
    assert_eq!(cmds.last(), Some(&JobCmd::End));

    let states = draw_states(&cmds);
    assert_eq!(states.len(), 12);

    // Border + inner fill of the rounded translucent quad.
    let border = states
        .iter()
        .find(|state| {
            state.pipeline == MaliPipelineKind::Solid as u32
                && matches!(state.draw, JobCmd::DrawSolid { color, .. } if *color == pack_color(Color::RED))
        })
        .expect("quad border draw");
    assert_eq!(border.scissor, (20, 20, 280, 140));
    assert!(!border.enabled, "opaque red border uses opaque blend state");
    assert_eq!(border.factors, (1, 0, 1, 0));
    match border.draw {
        JobCmd::DrawSolid { radii, flags, .. } => {
            assert_eq!(*radii, [8.0f32.to_bits(); 4]);
            assert_eq!(*flags, 0);
        }
        _ => unreachable!(),
    }
    let inner = states
        .iter()
        .find(|state| {
            matches!(state.draw, JobCmd::DrawSolid { color, .. } if *color == pack_color(Color::rgba(240, 240, 240, 220)))
        })
        .expect("inner fill");
    assert_eq!(inner.scissor, (22, 22, 276, 136));
    assert!(inner.enabled, "translucent quad enables source-over blending");
    assert_eq!(inner.factors, (2, 3, 1, 3));
    assert_eq!(inner.factors.0, MaliBlendFactor::SrcAlpha as u32);
    assert_eq!(inner.factors.1, MaliBlendFactor::InvSrcAlpha as u32);
    match inner.draw {
        JobCmd::DrawSolid { radii, .. } => assert_eq!(*radii, [6.0f32.to_bits(); 4]),
        _ => unreachable!(),
    }

    // Blurred shadow: six feathered layers, all alpha-blended.
    let shadow_layers: Vec<_> = states
        .iter()
        .filter(|state| {
            state.pipeline == MaliPipelineKind::Shadow as u32
                && matches!(state.draw, JobCmd::DrawSolid { .. })
        })
        .collect();
    assert_eq!(shadow_layers.len(), 6);
    let mut last_alpha = 0u32;
    for layer in &shadow_layers {
        assert!(layer.enabled, "shadow layer blends");
        assert_eq!(layer.factors, (2, 3, 1, 3));
        let JobCmd::DrawSolid { color, .. } = layer.draw else { unreachable!() };
        let alpha = color >> 24;
        assert!(alpha > 0 && alpha < 255, "layer alpha {alpha}");
        assert!(alpha >= last_alpha, "inner shadow layers are at least as opaque");
        last_alpha = alpha;
    }

    // Mono atlas sprite.
    let mono_draw = states
        .iter()
        .find(|state| {
            matches!(state.draw, JobCmd::DrawTextured { kind, .. } if *kind == MALI_TEXTURE_MONO)
        })
        .expect("mono textured draw");
    assert_eq!(mono_draw.pipeline, MaliPipelineKind::MonoTextured as u32);
    assert_eq!(mono_draw.scissor, (60, 60, 32, 32));
    assert!(mono_draw.enabled);
    match mono_draw.draw {
        JobCmd::DrawTextured { tile, tint, flags, .. } => {
            assert_eq!(*tile, [mono.rect.x, mono.rect.y, mono.rect.width, mono.rect.height]);
            assert_eq!(*tint, pack_color(Color::WHITE));
            assert_eq!(*flags, 0);
        }
        _ => unreachable!(),
    }

    // Polychrome atlas sprite samples its own tile.
    let poly_draw = states
        .iter()
        .find(|state| {
            matches!(state.draw, JobCmd::DrawTextured { kind, .. } if *kind == MALI_TEXTURE_POLY)
        })
        .expect("poly textured draw");
    assert_eq!(poly_draw.pipeline, MaliPipelineKind::PolyTextured as u32);
    assert_eq!(poly_draw.scissor, (120, 60, 40, 40));
    assert!(poly_draw.enabled);
    match poly_draw.draw {
        JobCmd::DrawTextured { tile, tint, .. } => {
            assert_eq!(*tile, [poly.rect.x, poly.rect.y, poly.rect.width, poly.rect.height]);
            assert_eq!(*tint, pack_color(Color::WHITE));
        }
        _ => unreachable!(),
    }

    // Underline compiles to its own solid draw.
    let underline = states
        .iter()
        .find(|state| state.pipeline == MaliPipelineKind::Underline as u32)
        .expect("underline draw");
    assert_eq!(underline.scissor, (60, 140, 220, 4));
    assert!(matches!(
        underline.draw,
        JobCmd::DrawSolid { color, .. } if *color == pack_color(Color::GREEN)
    ));

    // Pipeline table BO carries the five neutral descriptor records.
    let pipeline_bo = &st.mem[&1];
    assert_eq!(&pipeline_bo[..80], &pipeline_table_bytes()[..]);
    for (index, descriptor) in MALI_PIPELINES.iter().enumerate() {
        let expected = descriptor.encode();
        for (word, value) in expected.iter().enumerate() {
            let at = index * 16 + word * 4;
            assert_eq!(u32::from_le_bytes(pipeline_bo[at..at + 4].try_into().unwrap()), *value);
        }
    }

    // Atlas BOs are linear row-major images.
    let mono_bo = &st.mem[&3];
    for row in 0..2usize {
        let off = (mono.rect.y as usize + row) * 1024 + mono.rect.x as usize;
        assert_eq!(&mono_bo[off..off + 2], &MONO_PIXELS[row * 2..(row + 1) * 2]);
    }
    let poly_bo = &st.mem[&4];
    for row in 0..2usize {
        let off = ((poly.rect.y as usize + row) * 1024 + poly.rect.x as usize) * 4;
        assert_eq!(&poly_bo[off..off + 8], &POLY_PIXELS[row * 8..(row + 1) * 8]);
    }

    let stats = presenter.stats();
    assert_eq!(stats.frames_rendered, 1);
    assert_eq!(stats.gpu_submits, 1);
    assert_eq!(stats.fences_waited, 1);
    assert_eq!(stats.flips, 1);
    assert_eq!(stats.atlas_uploads, 2);
    assert_eq!(stats.atlas_bytes, 4 + 16);
    assert_eq!(stats.last_error, None);
}

#[test]
fn mali_presenter_uploads_atlas_once_and_on_dirty_or_failure_retry() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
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

    let frame0 = presenter.render(&mono_scene).expect("first frame");
    assert_eq!(frame0.atlas_uploads, 1);
    {
        let st = state.borrow();
        let writes: Vec<_> = st.writes.iter().filter(|(id, _, _)| *id == 3).cloned().collect();
        assert_eq!(writes.len(), 16, "one linear write per source row");
        for (row, (id, offset, bytes)) in writes.iter().enumerate() {
            assert_eq!(*id, 3);
            assert_eq!(
                *offset as usize,
                (mono.rect.y as usize + row) * 1024 + mono.rect.x as usize
            );
            let src = row * 8;
            assert_eq!(bytes.as_slice(), &mono_pixels[src..src + 8]);
        }
        assert_eq!(
            st.submits[0].write_bos.iter().map(|bo| bo.id).collect::<Vec<_>>(),
            vec![1, 3],
            "pipeline and mono atlas are dirty on first frame"
        );
        let mono_bo = &st.mem[&3];
        for y in 0..16u32 {
            for x in 0..8u32 {
                let off = (mono.rect.y + y) as usize * 1024 + (mono.rect.x + x) as usize;
                let src = (y * 8 + x) as usize;
                assert_eq!(mono_bo[off], mono_pixels[src]);
            }
        }
    }

    state.borrow_mut().writes.clear();
    let frame1 = presenter.render(&mono_scene).expect("steady frame");
    assert_eq!(frame1.atlas_uploads, 0, "clean atlas is not re-uploaded");
    {
        let st = state.borrow();
        assert!(st.writes.is_empty(), "steady frame performs no BO writes");
        assert!(st.submits[1].write_bos.is_empty());
    }

    let mono2 = presenter
        .atlas_mut()
        .insert(GlyphKey::new(3, 67, 16, AtlasKind::Monochrome), 2, 2, &[1, 2, 3, 4])
        .expect("mono glyph 2");
    mono_scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(20, 20, 22, 22),
        mono2,
        Color::WHITE,
    )));
    let frame2 = presenter.render(&mono_scene).expect("new mono tile");
    assert_eq!(frame2.atlas_uploads, 1);
    assert_eq!(
        state.borrow().submits[2].write_bos.iter().map(|bo| bo.id).collect::<Vec<_>>(),
        vec![3]
    );

    state.borrow_mut().writes.clear();
    let poly_key = GlyphKey::new(2, 66, 16, AtlasKind::Polychrome);
    let poly = presenter.atlas_mut().insert(poly_key, 2, 2, &[9; 16]).expect("poly glyph");
    let mut poly_scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    poly_scene.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(20, 20, 30, 30),
        poly,
    )));
    let frame3 = presenter.render(&poly_scene).expect("new poly tile");
    assert_eq!(frame3.atlas_uploads, 1);
    {
        let st = state.borrow();
        let writes: Vec<_> = st.writes.iter().filter(|(id, _, _)| *id == 4).cloned().collect();
        assert_eq!(writes.len(), 2);
        assert_eq!(
            writes[0].1 as usize,
            (poly.rect.y as usize) * 1024 * 4 + poly.rect.x as usize * 4
        );
        assert_eq!(st.submits[3].write_bos.iter().map(|bo| bo.id).collect::<Vec<_>>(), vec![4]);
    }

    state.borrow_mut().writes.clear();
    let patch = [0xAA, 0xBB, 0xCC, 0xDD];
    presenter.atlas_mut().update_region(poly_key, 1, 0, 1, 1, &patch).expect("region update");
    let frame4 = presenter.render(&poly_scene).expect("region update frame");
    assert_eq!(frame4.atlas_uploads, 1);
    {
        let st = state.borrow();
        assert_eq!(st.writes.len(), 1);
        let (id, offset, bytes) = &st.writes[0];
        assert_eq!(*id, 4);
        assert_eq!(
            *offset as usize,
            ((poly.rect.y as usize) * 1024 + poly.rect.x as usize + 1) * 4
        );
        assert_eq!(bytes.as_slice(), &patch);
    }

    // A transient write failure keeps the pending upload for retry.
    let mono3 = presenter
        .atlas_mut()
        .insert(GlyphKey::new(4, 68, 16, AtlasKind::Monochrome), 2, 2, &[7, 7, 7, 7])
        .expect("mono glyph 3");
    let mut retry_scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    retry_scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(0, 0, 8, 8),
        mono3,
        Color::WHITE,
    )));
    state.borrow_mut().fail_write_all = true;
    let err = presenter.render(&retry_scene).expect_err("upload write failure");
    assert!(err.to_string().contains("mock write failure"), "{err}");
    {
        let stats = presenter.stats();
        assert_eq!(stats.render_failures, 1);
        assert_eq!(stats.atlas_uploads, 4, "failed upload is not counted yet");
    }
    state.borrow_mut().fail_write_all = false;
    state.borrow_mut().writes.clear();
    let frame5 = presenter.render(&retry_scene).expect("retry frame");
    assert_eq!(frame5.atlas_uploads, 1, "pending upload retried");
    assert_eq!(state.borrow().writes.iter().filter(|(id, _, _)| *id == 3).count(), 2);
    let stats = presenter.stats();
    assert_eq!(stats.frames_rendered, 6);
    assert_eq!(stats.atlas_uploads, 5);
    assert_eq!(stats.atlas_inserts, 4);
    assert_eq!(stats.atlas_updates, 1);
    assert_eq!(stats.atlas_bytes, 128 + 4 + 16 + 4 + 4);
}

#[test]
fn mali_presenter_clips_scissors_and_sets_blend_per_draw() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 640, 480).expect("presenter");
    let mono = presenter
        .atlas_mut()
        .insert(GlyphKey::new(1, 1, 8, AtlasKind::Monochrome), 2, 2, &MONO_PIXELS)
        .expect("mono");
    let poly = presenter
        .atlas_mut()
        .insert(GlyphKey::new(1, 2, 8, AtlasKind::Polychrome), 2, 2, &POLY_PIXELS)
        .expect("poly");

    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 640, 480));
    scene.background = Color::rgba(1, 2, 3, 255);
    let mut clipped_quad =
        Quad::new(Rectangle::from_coords(10, 20, 200, 100), Color::rgba(10, 20, 30, 128));
    clipped_quad.clip = Rectangle::from_coords(20, 30, 80, 60);
    scene.push(ScenePrimitive::Quad(clipped_quad));
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(0, 0, 100, 100),
        Color::rgba(1, 2, 3, 255),
    )));
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(0, 0, 50, 50),
        Color::rgba(255, 0, 0, 0),
    )));
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(700, 700, 750, 750),
        Color::BLACK,
    )));
    let mut mono_clip = MonochromeSprite::new(
        Rectangle::from_coords(50, 60, 100, 110),
        mono,
        Color::rgba(200, 100, 50, 128),
    );
    mono_clip.clip = Rectangle::from_coords(60, 70, 90, 100);
    scene.push(ScenePrimitive::MonochromeSprite(mono_clip));
    let mut poly_sprite = PolychromeSprite::new(Rectangle::from_coords(300, 200, 360, 260), poly);
    poly_sprite.clip = Rectangle::from_coords(310, 210, 500, 500);
    poly_sprite.opacity = 0.5;
    scene.push(ScenePrimitive::PolychromeSprite(poly_sprite));
    let mut shadow =
        Shadow::new(Rectangle::from_coords(10, 300, 110, 400), Color::rgba(0, 0, 0, 100), 0.0);
    shadow.clip = Rectangle::from_coords(20, 310, 200, 500);
    shadow.corner_radius = 5.0;
    scene.push(ScenePrimitive::Shadow(shadow));
    let mut underline = Underline::new(
        Rectangle::from_coords(400, 100, 500, 103),
        Color::rgba(0, 255, 0, 128),
        3.0,
    );
    underline.clip = Rectangle::from_coords(410, 100, 600, 200);
    scene.push(ScenePrimitive::Underline(underline));

    let frame = presenter.render(&scene).expect("frame");
    assert_eq!(frame.primitives, 8);
    assert_eq!(frame.draw_calls, 6);
    let (header, cmds) = decode_job(&submit_job(&state));
    assert_eq!(header.width, 640);
    assert_eq!(header.height, 480);
    assert_eq!(header.background, pack_color(Color::rgba(1, 2, 3, 255)));
    let states = draw_states(&cmds);
    assert_eq!(states.len(), 6);

    let translucent = &states[0];
    assert_eq!(translucent.scissor, (20, 30, 60, 30));
    assert!(translucent.enabled);
    assert_eq!(translucent.factors, (2, 3, 1, 3));

    let opaque = &states[1];
    assert_eq!(opaque.scissor, (0, 0, 100, 100));
    assert!(!opaque.enabled);
    assert_eq!(opaque.factors, (1, 0, 1, 0));

    let mono_state = &states[2];
    assert_eq!(mono_state.scissor, (60, 70, 30, 30));
    assert!(mono_state.enabled);
    assert!(matches!(
        mono_state.draw,
        JobCmd::DrawTextured { kind, tint, .. }
            if *kind == MALI_TEXTURE_MONO
                && *tint == pack_color(Color::rgba(200, 100, 50, 128))
    ));

    let poly_state = &states[3];
    assert_eq!(poly_state.scissor, (310, 210, 50, 50));
    assert!(poly_state.enabled);
    assert!(matches!(
        poly_state.draw,
        JobCmd::DrawTextured { kind, tint, .. }
            if *kind == MALI_TEXTURE_POLY
                && *tint == pack_color(Color::WHITE.with_alpha(128))
    ));

    let shadow_state = &states[4];
    assert_eq!(shadow_state.pipeline, MaliPipelineKind::Shadow as u32);
    assert_eq!(shadow_state.scissor, (20, 310, 90, 90));
    assert!(shadow_state.enabled);
    assert!(matches!(
        shadow_state.draw,
        JobCmd::DrawSolid { color, radii, .. }
            if *color == pack_color(Color::rgba(0, 0, 0, 100))
                && *radii == [5.0f32.to_bits(); 4]
    ));

    let underline_state = &states[5];
    assert_eq!(underline_state.pipeline, MaliPipelineKind::Underline as u32);
    assert_eq!(underline_state.scissor, (410, 100, 90, 3));
    assert!(underline_state.enabled);
}

#[test]
fn mali_presenter_resize_reallocates_target_and_updates_geometry() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(600, 400, 800, 600),
        Color::WHITE,
    )));
    let frame0 = presenter.render(&scene).expect("frame 0");
    assert_eq!(frame0.width, 1280);
    assert_eq!(frame0.height, 720);
    {
        let (header, cmds) = decode_job(&submit_job(&state));
        assert_eq!((header.width, header.height, header.target), (1280, 720, 2));
        let states = draw_states(&cmds);
        assert_eq!(states[0].scissor, (600, 400, 200, 200));
    }

    presenter.resize(640, 480).expect("resize");
    assert_eq!(presenter.target_resource(), 5);
    {
        let st = state.borrow();
        assert_eq!(st.allocs.len(), 5);
        assert_eq!(st.allocs[4], (640 * 480 * 4, 64));
        assert_eq!(st.frees, vec![2], "old target released after replacement");
    }
    let frame1 = presenter.render(&scene).expect("frame 1");
    assert_eq!(frame1.width, 640);
    assert_eq!(frame1.height, 480);
    {
        let st = state.borrow();
        let submit = st.submits.last().unwrap();
        assert_eq!(submit.target.id, 5);
        let (header, cmds) = decode_job(&submit.job);
        assert_eq!((header.width, header.height, header.target), (640, 480, 5));
        let states = draw_states(&cmds);
        assert_eq!(states[0].scissor, (600, 400, 40, 80));
        assert_eq!(st.flips.last().copied(), Some((5, 2)));
    }

    presenter.resize(640, 480).expect("no-op resize");
    assert_eq!(state.borrow().allocs.len(), 5);
    assert_eq!(presenter.target_resource(), 5);

    state.borrow_mut().fail_alloc_all = true;
    let err = presenter.resize(320, 200).expect_err("alloc failure");
    assert!(err.to_string().contains("mock alloc failure"), "{err}");
    assert_eq!(presenter.target_resource(), 5);
    assert_eq!(presenter.device_info().width, 1280);
    assert!(state.borrow().mem.contains_key(&5));
    let frame2 = presenter.render(&scene).expect("frame after failed resize");
    assert_eq!((frame2.width, frame2.height), (640, 480));
    assert_eq!(state.borrow().submits.last().unwrap().target.id, 5);

    state.borrow_mut().fail_alloc_all = false;
    state.borrow_mut().fail_info = true;
    assert!(presenter.resize(320, 200).is_err());
    assert_eq!((presenter.device_info().width, presenter.device_info().height), (1280, 720));
    let frame3 = presenter.render(&scene).expect("frame after failed info");
    assert_eq!(frame3.width, 640);
    assert_eq!(presenter.target_resource(), 5);
    state.borrow_mut().fail_info = false;

    presenter.resize(320, 200).expect("resize 2");
    assert_eq!(presenter.target_resource(), 6);
    let frame4 = presenter.render(&scene).expect("frame 4");
    assert_eq!((frame4.width, frame4.height), (320, 200));
}

#[test]
fn mali_presenter_multiple_frames_fences_and_optional_present() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.push(ScenePrimitive::Quad(Quad::new(Rectangle::from_coords(4, 4, 40, 40), Color::WHITE)));
    for fence in 1..=3 {
        let frame = presenter.render(&scene).expect("frame");
        assert_eq!(frame.fence, Some(fence));
        assert_eq!(frame.presentation, Presentation::MaliSlot { slot: 2, fence });
        assert!(frame.uses_gpu());
    }
    {
        let st = state.borrow();
        assert_eq!(st.submits.len(), 3);
        assert_eq!(st.waited, vec![1, 2, 3]);
        assert_eq!(st.flips, vec![(2, 1), (2, 2), (2, 3)]);
    }
    let stats = presenter.stats();
    assert_eq!(stats.render_calls, 3);
    assert_eq!(stats.frames_rendered, 3);
    assert_eq!(stats.gpu_submits, 3);
    assert_eq!(stats.fences_waited, 3);
    assert_eq!(stats.flips, 3);

    presenter.set_present(false);
    let frame = presenter.render(&scene).expect("frame without present");
    assert_eq!(frame.fence, Some(4));
    assert_eq!(state.borrow().flips.len(), 3);
    assert_eq!(presenter.stats().flips, 3);

    presenter.set_present(true);
    let frame = presenter.render(&scene).expect("present restored");
    assert_eq!(frame.fence, Some(5));
    assert_eq!(state.borrow().flips.last().copied(), Some((2, 5)));
}

#[test]
fn mali_presenter_tracks_device_and_render_failures() {
    let (device, state) = MockMaliDevice::new();
    let sample_stats =
        MaliStats { submitted: 7, completed: 6, failed: 1, resets: 2, faults: 3, drains: 4 };
    state.borrow_mut().stats = sample_stats;
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    assert_eq!(presenter.device_stats().expect("device stats"), sample_stats);
    state.borrow_mut().fail_stats = true;
    assert!(presenter.device_stats().is_err());
    state.borrow_mut().fail_stats = false;

    let huge = vec![0u8; 2048];
    let exhausted =
        presenter.atlas_mut().insert(GlyphKey::new(9, 1, 8, AtlasKind::Monochrome), 2048, 1, &huge);
    assert!(matches!(exhausted, Err(r9_gpui::AtlasError::Exhausted)));
    presenter.atlas_mut().clear_plane(AtlasKind::Polychrome);
    let stats = presenter.stats();
    assert_eq!(stats.atlas_exhaustions, 1);
    assert_eq!(stats.atlas_clears, 1);
    assert_eq!(stats.atlas_mono_clears, 0);
    assert_eq!(stats.atlas_poly_clears, 1);

    let scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    state.borrow_mut().fail_submit = true;
    let err = presenter.render(&scene).expect_err("submit failure");
    assert!(err.to_string().contains("mock submit failure"), "{err}");
    {
        let stats = presenter.stats();
        assert_eq!(stats.render_calls, 1);
        assert_eq!(stats.render_failures, 1);
        assert_eq!(stats.frames_rendered, 0);
        assert_eq!(stats.gpu_submits, 0);
        assert_eq!(stats.fences_waited, 0);
        assert_eq!(stats.last_error.as_deref(), Some("mock submit failure"));
    }
    assert_eq!(presenter.target_ownership()[0].state, SwapchainSlotState::Free);
    state.borrow_mut().fail_submit = false;
    let frame = presenter.render(&scene).expect("recovered frame");
    assert_eq!(frame.fence, Some(1));
    assert_eq!(presenter.stats().frames_rendered, 1);
    assert_eq!(
        presenter.target_ownership()[0].state,
        SwapchainSlotState::Presented { fence: 1 }
    );

    state.borrow_mut().fail_wait = true;
    assert!(presenter.render(&scene).is_err());
    let stats = presenter.stats();
    assert_eq!(stats.render_failures, 2);
    assert_eq!(stats.gpu_submits, 2);
    assert_eq!(stats.fences_waited, 1);
    let ownership = presenter.target_ownership()[0];
    assert_eq!(ownership.state, SwapchainSlotState::InFlight { fence: 2 });
    assert_eq!(ownership.pending_fence, Some(2));
    assert_eq!(ownership.display_fence, None);
    state.borrow_mut().fail_wait = false;
    assert!(presenter.render(&scene).is_ok());

    state.borrow_mut().fail_flip = true;
    let err = presenter.render(&scene).expect_err("flip failure");
    assert!(err.to_string().contains("mock flip failure"), "{err}");
    let stats = presenter.stats();
    assert_eq!(stats.render_failures, 3);
    assert_eq!(stats.gpu_submits, 4);
    assert_eq!(stats.fences_waited, 4, "failed wait fence re-waited before reuse");
    assert_eq!(stats.display_releases_waited, 2);
    state.borrow_mut().fail_flip = false;
    assert!(presenter.render(&scene).is_ok());
    assert_eq!(presenter.stats().frames_rendered, 3);

    let mut a = MaliPresenterStats {
        render_calls: 2,
        frames_rendered: 3,
        atlas_uploads: 5,
        bo_allocations: 7,
        last_error: Some("old".into()),
        ..Default::default()
    };
    let b = MaliPresenterStats {
        render_calls: 4,
        frames_rendered: 6,
        atlas_uploads: 11,
        bo_allocations: 13,
        last_error: Some("new".into()),
        ..Default::default()
    };
    a.merge(&b);
    assert_eq!(a.render_calls, 6);
    assert_eq!(a.frames_rendered, 9);
    assert_eq!(a.atlas_uploads, 16);
    assert_eq!(a.bo_allocations, 20);
    assert_eq!(a.last_error.as_deref(), Some("new"));
}

#[test]
fn mali_presenter_init_failure_rolls_back_allocations() {
    let (device, state) = MockMaliDevice::new();
    state.borrow_mut().fail_alloc_at_least = Some(4 * 1024 * 1024);
    let err = MaliPresenter::new(Box::new(device), 1280, 720)
        .err()
        .expect("polychrome atlas failure must fail init");
    assert!(err.to_string().contains("mock alloc failure"), "{err}");
    {
        let st = state.borrow();
        assert_eq!(st.allocs.len(), 4);
        assert_eq!(st.frees.len(), 3, "earlier allocations freed on failure");
        assert!(st.mem.is_empty());
        assert!(st.sizes.is_empty());
    }

    let (device, state) = MockMaliDevice::new();
    state.borrow_mut().fail_write_all = true;
    let err = MaliPresenter::new(Box::new(device), 1280, 720)
        .err()
        .expect("pipeline upload failure must fail init");
    assert!(err.to_string().contains("mock write failure"), "{err}");
    {
        let st = state.borrow();
        assert_eq!(st.frees.len(), 4, "all allocations freed after upload failure");
        assert!(st.mem.is_empty());
    }

    let (device, state) = MockMaliDevice::new();
    state.borrow_mut().fail_info = true;
    assert!(MaliPresenter::new(Box::new(device), 1280, 720).is_err());
    assert!(state.borrow().allocs.is_empty());

    let (mut device, state) = MockMaliDevice::new();
    device.info = MaliDeviceInfo { width: 1280, height: 720, pitch: 1280, refresh_hz: 60 };
    let err = MaliPresenter::new(Box::new(device), 1280, 720).err().expect("bad pitch must fail");
    assert!(err.to_string().contains("invalid"), "{err}");
    assert!(state.borrow().allocs.is_empty());
}

#[test]
fn mali_factory_without_device_reports_no_gpu_for_software_fallback() {
    let factory = MaliWindowFactory::unavailable();
    let err = factory.create(640, 480).err().expect("no Mali device");
    assert!(matches!(err, PresenterError::NoGpu));
    assert!(factory.device().is_none());

    let (device, _state) = MockMaliDevice::new();
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
    let factory = MaliWindowFactory::new(Rc::clone(&shared));
    assert!(factory.device().is_some());
    let mut presenter = factory.create(1280, 720).expect("presenter");
    assert!(presenter.resize(320, 200).is_ok());
    let frame = presenter
        .render(&Scene::new(Rectangle::from_coords(0, 0, 320, 200)))
        .expect("empty scene clear");
    assert_eq!((frame.width, frame.height), (320, 200));
    assert!(presenter.uses_gpu());
    assert!(!mali_available(Path::new("/definitely/no/mali/here")));
}

#[test]
fn mali_window_falls_back_to_software_when_device_submit_fails() {
    let (device, state) = MockMaliDevice::new();
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(MaliWindowFactory::new(shared));
    let mock = support::MockWsys::new();
    let draw = support::MockDraw::new();
    let surface: Rc<dyn r9_gpui::SoftwareSurface> =
        Rc::new(support::display_with_draw(draw, 1280, 720));
    let platform = R9Platform::with_parts(
        "mali-test",
        Rc::new(mock.clone()),
        surface,
        Some(factory),
        support::test_display(1280, 720, 1.0),
    );
    let window = platform.open_window(WindowOptions::new("mali", 1280, 720)).expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Venus);
    assert!(window.uses_gpu());
    let scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    let frame = window.draw(&scene).expect("gpu frame");
    assert!(!frame.software);
    assert_eq!(state.borrow().submits.len(), 1);

    state.borrow_mut().fail_submit = true;
    let frame = window.draw(&scene).expect("fallback frame");
    assert!(frame.software);
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
    assert!(!window.uses_gpu());
    state.borrow_mut().fail_submit = false;
    let again = window.draw(&scene).expect("sticky software");
    assert!(again.software);
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
    assert_eq!(state.borrow().submits.len(), 1);
}

#[test]
fn mali_window_uses_software_when_factory_is_unavailable() {
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(MaliWindowFactory::unavailable());
    let mock = support::MockWsys::new();
    let draw = support::MockDraw::new();
    let surface: Rc<dyn r9_gpui::SoftwareSurface> =
        Rc::new(support::display_with_draw(draw, 640, 480));
    let platform = R9Platform::with_parts(
        "mali-test-software",
        Rc::new(mock),
        surface,
        Some(factory),
        support::test_display(640, 480, 1.0),
    );
    let window = platform.open_window(WindowOptions::new("mali-soft", 640, 480)).expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Software);
    assert!(!window.uses_gpu());
    let frame =
        window.draw(&Scene::new(Rectangle::from_coords(0, 0, 640, 480))).expect("software frame");
    assert!(frame.software);
}

#[test]
fn mali_pipeline_descriptors_are_neutral_and_consistent() {
    assert_eq!(MALI_PIPELINES.len(), 5);
    assert_eq!(
        MALI_PIPELINES.map(|descriptor| descriptor.kind),
        [
            MaliPipelineKind::Solid,
            MaliPipelineKind::Shadow,
            MaliPipelineKind::MonoTextured,
            MaliPipelineKind::PolyTextured,
            MaliPipelineKind::Underline,
        ]
    );
    let solid = MaliPipelineDescriptor::for_kind(MaliPipelineKind::Solid);
    assert_eq!(solid.texture, MaliTextureFormat::None);
    assert_eq!(solid.blend, MaliBlendState::OPAQUE);
    let mono = MaliPipelineDescriptor::for_kind(MaliPipelineKind::MonoTextured);
    assert_eq!(mono.texture, MaliTextureFormat::R8);
    assert_eq!(mono.blend, MaliBlendState::ALPHA);
    let poly = MaliPipelineDescriptor::for_kind(MaliPipelineKind::PolyTextured);
    assert_eq!(poly.texture, MaliTextureFormat::Rgba8);
    assert_eq!(poly.blend, MaliBlendState::ALPHA);
    let shadow = MaliPipelineDescriptor::for_kind(MaliPipelineKind::Shadow);
    assert_eq!(shadow.texture, MaliTextureFormat::None);
    assert_eq!(shadow.blend, MaliBlendState::ALPHA);
    let bytes = pipeline_table_bytes();
    assert_eq!(bytes.len(), MALI_PIPELINES.len() * 16);
    assert_ne!(MaliBlendState::ALPHA.encode_word(), MaliBlendState::OPAQUE.encode_word());
    assert_eq!(MALI_JOB_HEADER_WORDS, 10);
    let _ = (MaliBlendFactor::Zero, MaliBlendFactor::One);
}

#[test]
fn mali_single_buffer_waits_display_release_before_overwriting_active_front() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    let frame0 = presenter.render(&scene).expect("frame 0");
    assert_eq!(frame0.presentation, Presentation::MaliSlot { slot: 2, fence: 1 });
    {
        let st = state.borrow();
        assert_eq!(st.submits.len(), 1);
        assert_eq!(st.flips, vec![(2, 1)]);
        assert_eq!(st.waited, vec![1]);
        assert!(st.display_release_waits.is_empty(), "first frame does not await release");
    }
    let ownership = presenter.target_ownership();
    assert_eq!(ownership.len(), 1);
    assert_eq!(ownership[0].state, SwapchainSlotState::Presented { fence: 1 });
    assert_eq!(ownership[0].pending_fence, None);
    assert_eq!(ownership[0].display_fence, Some(1));
    assert_eq!(ownership[0].uses, 1);

    let tile = presenter
        .atlas_mut()
        .insert(GlyphKey::new(1, 65, 16, AtlasKind::Monochrome), 2, 2, &MONO_PIXELS)
        .expect("mono glyph");
    let mut scene1 = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene1.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(4, 4, 8, 8),
        tile,
        Color::WHITE,
    )));
    let event_start = state.borrow().events.len();
    let frame1 = presenter.render(&scene1).expect("frame 1");
    assert_eq!(frame1.presentation, Presentation::MaliSlot { slot: 2, fence: 2 });
    assert_eq!(frame1.atlas_uploads, 1);
    {
        let st = state.borrow();
        assert_eq!(st.display_release_waits, vec![1], "second frame waits release of first frame");
        assert_eq!(st.submits.len(), 2);
        assert_eq!(st.flips, vec![(2, 1), (2, 2)]);
        assert_eq!(st.waited, vec![1, 2]);
        let release_pos = st
            .events
            .iter()
            .position(|event| *event == MockMaliEvent::DisplayReleaseWait(1))
            .expect("display release wait");
        let write_pos = st.events[event_start..]
            .iter()
            .position(|event| *event == MockMaliEvent::WriteBo(3))
            .map(|pos| pos + event_start)
            .expect("atlas BO write on second frame");
        let submit_pos = st
            .events
            .iter()
            .position(|event| *event == MockMaliEvent::Submit(2))
            .expect("second submit");
        let flip_pos = st
            .events
            .iter()
            .position(|event| *event == MockMaliEvent::Flip(2, 2))
            .expect("second flip");
        assert!(
            release_pos < write_pos && release_pos < submit_pos && release_pos < flip_pos,
            "display release must precede any BO write/submit/flip on reuse: {:?}",
            st.events
        );
    }
    let ownership = presenter.target_ownership();
    assert_eq!(ownership[0].state, SwapchainSlotState::Presented { fence: 2 });
    assert_eq!(ownership[0].pending_fence, None);
    assert_eq!(ownership[0].display_fence, Some(2));
    assert_eq!(ownership[0].uses, 2);
    let swap = presenter.swapchain();
    assert_eq!(swap.presentations(), 2);
    assert_eq!(swap.releases(), 1);
    assert_eq!(swap.stalls(), 1, "single-buffer awaits release instead of queuing");
    let stats = presenter.stats();
    assert_eq!(stats.display_releases_waited, 1);
    assert_eq!(stats.display_release_failures, 0);
    assert_eq!(stats.fences_waited, 2);
}

#[test]
fn mali_single_buffer_unavailable_display_release_fails_closed() {
    let (device, state) = MockMaliDevice::new();
    state.borrow_mut().fail_display_release = true;
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    let frame0 = presenter.render(&scene).expect("frame 0");
    assert_eq!(frame0.presentation, Presentation::MaliSlot { slot: 2, fence: 1 });
    state.borrow_mut().mem.get_mut(&2).expect("target BO")[..8].copy_from_slice(&[0xA5; 8]);

    let err = presenter.render(&scene).expect_err("second frame must fail closed");
    assert!(err.to_string().contains("mali: display release fences unavailable"), "{err}");
    {
        let st = state.borrow();
        assert_eq!(st.display_release_waits, vec![1]);
        assert_eq!(st.submits.len(), 1, "no new submit over displayed target");
        assert_eq!(st.flips, vec![(2, 1)], "no new flip");
        assert_eq!(st.waited, vec![1], "no GPU wait after first frame");
        assert_eq!(&st.mem[&2][..8], &[0xA5; 8], "active front BO untouched");
        assert_eq!(st.frees, Vec::<u32>::new(), "displayed BO not freed");
    }
    let ownership = presenter.target_ownership();
    assert_eq!(ownership[0].state, SwapchainSlotState::Presented { fence: 1 });
    assert_eq!(ownership[0].pending_fence, None);
    assert_eq!(ownership[0].display_fence, Some(1));
    let stats = presenter.stats();
    assert_eq!(stats.frames_rendered, 1);
    assert_eq!(stats.render_failures, 1);
    assert_eq!(stats.display_releases_waited, 0);
    assert_eq!(stats.display_release_failures, 1);

    let allocs_before = state.borrow().allocs.len();
    let resize_err = presenter.resize(640, 480).expect_err("resize must fail closed");
    assert!(
        resize_err.to_string().contains("mali: display release fences unavailable"),
        "{resize_err}"
    );
    {
        let st = state.borrow();
        assert_eq!(st.allocs.len(), allocs_before, "no replacement allocation before release");
        assert!(st.mem.contains_key(&2), "displayed BO remains allocated");
        assert_eq!(st.frees, Vec::<u32>::new());
    }
    assert_eq!(presenter.target_resource(), 2);
    assert_eq!(presenter.device_info().width, 1280);
    assert_eq!(presenter.stats().display_release_failures, 2);

    drop(presenter);
    let st = state.borrow();
    assert!(st.mem.contains_key(&2), "drop must not free a displayed BO without release");
    for freed in [1u32, 3, 4] {
        assert!(!st.mem.contains_key(&freed), "non-target BO {freed} freed");
    }
    assert_eq!(st.frees, vec![1, 3, 4]);
}
