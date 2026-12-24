mod mali_support;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use r9_draw::{Color, Point, Rectangle};
use r9_gpui::atlas::{AtlasKind, AtlasRect, AtlasTile, GlyphAtlas, GlyphKey};
use r9_gpui::composition::{
    CompositionLayer, CompositionModel, CompositionTracker, CursorImage, DamagePolicy,
    FrameScheduler, FrameSwapchain, SoftwareCursor, SwapchainError, SwapchainSlotState,
    SweepOverlay, composite_cursor_rgba, merge_damage_rects,
};
use r9_gpui::scene::{MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow};
use r9_gpui::{
    MaliPresenter, MaliPresenterConfig, MaliSubmit, MaliWaitMode, Presentation, PresenterError,
    ScenePresenter,
};

use mali_support::MockMaliDevice;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 320, 240);

fn tile(kind: AtlasKind, x: u32, y: u32, w: u32, h: u32) -> AtlasTile {
    AtlasTile { kind, rect: AtlasRect::new(x, y, w, h), image: 1 }
}

fn quad(rect: Rectangle, color: Color) -> ScenePrimitive {
    ScenePrimitive::Quad(Quad::new(rect, color).with_border(Color::TRANSPARENT, [0.0; 4]))
}

fn layer(id: u32, rect: Rectangle, color: Color) -> CompositionLayer {
    let mut layer = CompositionLayer::new(id, rect);
    layer.push(quad(rect, color));
    layer
}

fn colors_in(scene: &Scene) -> Vec<u32> {
    scene
        .primitives()
        .iter()
        .filter_map(|p| match p {
            ScenePrimitive::Quad(q) => Some(q.background.0),
            _ => None,
        })
        .collect()
}

#[test]
fn damage_coalescing_merges_overlapping_touching_and_clips_to_screen() {
    let policy = DamagePolicy { max_rects: 8, full_screen_percent: 90 };
    let a = Rectangle::from_coords(10, 10, 30, 30);
    let overlap = Rectangle::from_coords(20, 20, 45, 45);
    let touching = Rectangle::from_coords(45, 20, 70, 45);
    let far = Rectangle::from_coords(200, 200, 210, 210);
    let offscreen = Rectangle::from_coords(-20, -10, 5, 5);
    let merged = merge_damage_rects(vec![a, overlap, touching, far, offscreen], SCREEN, policy);
    assert_eq!(merged.len(), 3, "{merged:?}");
    assert!(merged.contains(&Rectangle::from_coords(10, 10, 70, 45)));
    assert!(merged.contains(&Rectangle::from_coords(0, 0, 5, 5)));
    assert!(merged.contains(&far));
    assert!(merged.iter().all(|r| SCREEN.contains_rect(*r)));

    let mut accumulator = r9_gpui::composition::DamageAccumulator::new(SCREEN, policy);
    assert!(accumulator.take().is_empty());
    accumulator.invalidate(a);
    accumulator.invalidate(far);
    accumulator.invalidate(Rectangle::from_coords(30, 10, 40, 30)); // touches/overlaps a
    let taken = accumulator.take();
    assert_eq!(taken.len(), 2, "{taken:?}");
    assert_eq!(taken[0], Rectangle::from_coords(10, 10, 40, 30));
    assert_eq!(taken[1], far);
    assert!(accumulator.take().is_empty(), "take drains damage");
}

#[test]
fn damage_coalescing_falls_back_to_full_screen_when_threshold_exceeded() {
    let policy = DamagePolicy { max_rects: 4, full_screen_percent: 90 };
    let rects: Vec<Rectangle> =
        (0..5).map(|i| Rectangle::from_coords(i * 40, 0, i * 40 + 10, 10)).collect();
    assert_eq!(merge_damage_rects(rects.clone(), SCREEN, policy), vec![SCREEN]);

    // Area threshold also coalesces to full screen.
    let policy = DamagePolicy { max_rects: 16, full_screen_percent: 50 };
    let big =
        vec![Rectangle::from_coords(0, 0, 160, 240), Rectangle::from_coords(160, 0, 200, 240)];
    assert_eq!(merge_damage_rects(big, SCREEN, policy), vec![SCREEN]);

    let mut accumulator = r9_gpui::composition::DamageAccumulator::new(SCREEN, policy);
    accumulator.invalidate(Rectangle::from_coords(0, 0, 20, 20));
    accumulator.invalidate_all();
    assert_eq!(accumulator.take(), vec![SCREEN]);
    let stats = accumulator.stats();
    assert_eq!(stats.taken, 1);
    assert_eq!(stats.full_screen, 1);
}

#[test]
fn composition_culls_fully_occluded_windows_and_shadows_and_clips_partial() {
    let mut bottom = layer(1, Rectangle::from_coords(20, 20, 200, 180), Color::RED);
    bottom.push_shadow(Shadow::new(
        Rectangle::from_coords(10, 10, 210, 190),
        Color::rgba(0, 0, 0, 128),
        4.0,
    ));
    let mut hidden = layer(2, Rectangle::from_coords(40, 40, 100, 100), Color::GREEN);
    hidden.push_shadow(Shadow::new(
        Rectangle::from_coords(30, 30, 110, 110),
        Color::rgba(0, 0, 0, 128),
        2.0,
    ));
    let top = layer(3, Rectangle::from_coords(30, 30, 210, 190), Color::BLUE);
    let top_bounds = top.bounds;

    let mut model = CompositionModel::new(SCREEN);
    model.push_layer(bottom);
    model.push_layer(hidden);
    model.push_layer(top);
    let frame = model.compose();

    let colors = colors_in(&frame.scene);
    assert!(!colors.contains(&Color::GREEN.0), "hidden layer emits no draw work");
    assert!(colors.contains(&Color::RED.0), "top does not cover whole bottom");
    assert!(colors.contains(&Color::BLUE.0));
    assert_eq!(frame.stats.layers, 3);
    assert_eq!(frame.stats.culled_layers, 1);
    assert_eq!(frame.stats.shadows_occluded, 1, "{:?}", frame.stats);
    // The hidden layer's shadow is fully culled; the bottom shadow keeps two visible strips.
    assert_eq!(
        frame.scene.primitives().iter().filter(|p| matches!(p, ScenePrimitive::Shadow(_))).count(),
        2
    );
    // The bottom window's content is clipped to the two visible strips outside top.
    let mut red_clips: Vec<Rectangle> = frame
        .scene
        .primitives()
        .iter()
        .filter_map(|p| match p {
            ScenePrimitive::Quad(q) if q.background == Color::RED => Some(q.clip),
            _ => None,
        })
        .collect();
    red_clips.sort_by_key(|r| (r.min.y, r.min.x));
    assert_eq!(
        red_clips,
        vec![Rectangle::from_coords(20, 20, 200, 30), Rectangle::from_coords(20, 30, 30, 180),]
    );
    for clip in red_clips {
        assert!(clip.intersect(top_bounds).is_none(), "clip {clip:?} overlaps top");
    }
    // Stacking order: bottom primitives precede top primitives.
    let order: Vec<u32> = colors;
    let red_at = order.iter().position(|c| *c == Color::RED.0).unwrap();
    let blue_at = order.iter().position(|c| *c == Color::BLUE.0).unwrap();
    assert!(red_at < blue_at, "back-to-front stacking order");
}

#[test]
fn composition_respects_stacking_order_and_partial_region_clipping() {
    let low = layer(1, Rectangle::from_coords(0, 0, 200, 200), Color::RED);
    let mid = layer(2, Rectangle::from_coords(50, 50, 250, 250), Color::GREEN);
    let high = layer(3, Rectangle::from_coords(100, 100, 150, 150), Color::BLUE);
    let mut model = CompositionModel::new(SCREEN);
    model.push_layer(low).push_layer(mid).push_layer(high);
    let frame = model.compose();
    let colors = colors_in(&frame.scene);
    assert!(
        colors.iter().position(|c| *c == Color::RED.0)
            < colors.iter().position(|c| *c == Color::GREEN.0)
    );
    assert!(
        colors.iter().position(|c| *c == Color::GREEN.0)
            < colors.iter().position(|c| *c == Color::BLUE.0)
    );
    assert!(frame.scene.primitives().len() > 3, "partially occluded layers emit visible pieces");
    for p in frame.scene.primitives() {
        if let ScenePrimitive::Quad(q) = p {
            assert!(q.clip != Rectangle::from_coords(0, 0, 0, 0));
            if q.background == Color::BLUE {
                assert_eq!(q.clip, Rectangle::from_coords(100, 100, 150, 150));
            }
        }
    }
}

#[test]
fn sweep_overlay_emits_strips_and_damages_old_and_new_outline() {
    let mut model = CompositionModel::new(SCREEN);
    model.push_layer(layer(1, Rectangle::from_coords(0, 0, 100, 100), Color::RED));
    let sweep = SweepOverlay::new(Rectangle::from_coords(20, 20, 90, 70), 2, Color::GREEN);
    model.sweep = Some(sweep.clone());
    let frame = model.compose();
    let strips = sweep.strips();
    assert_eq!(strips.len(), 4);
    assert_eq!(frame.sweep_strips, strips);
    let sweep_quads: Vec<&Quad> = frame
        .scene
        .primitives()
        .iter()
        .filter_map(|p| match p {
            ScenePrimitive::Quad(q) if q.background == Color::GREEN => Some(q),
            _ => None,
        })
        .collect();
    assert_eq!(sweep_quads.len(), 4);
    assert_eq!(sweep_quads.iter().map(|q| q.bounds).collect::<Vec<_>>(), strips);
    assert!(
        matches!(frame.scene.primitives().last(), Some(ScenePrimitive::Quad(q)) if q.background == Color::GREEN)
    );

    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    let first = tracker.update(&model);
    assert_eq!(first, vec![SCREEN]);
    model.sweep = None;
    let cleared = tracker.update(&model);
    for strip in &strips {
        assert!(
            cleared.iter().any(|r| r.intersect(*strip) == Some(*strip)),
            "old sweep strip {strip:?} not damaged: {cleared:?}"
        );
    }

    // Moving the sweep preview invalidates both the old and new outlines, not the whole screen.
    model.sweep = Some(SweepOverlay::new(Rectangle::from_coords(20, 20, 90, 70), 2, Color::GREEN));
    tracker.update(&model);
    let before = tracker.stats();
    model.sweep =
        Some(SweepOverlay::new(Rectangle::from_coords(120, 100, 220, 180), 2, Color::GREEN));
    let damage = tracker.update(&model);
    assert!(!damage.is_empty());
    assert!(damage.iter().all(|r| r != &SCREEN), "sweep redraw stays partial: {damage:?}");
    let stats = tracker.stats();
    assert_eq!(stats.damaged_frames, before.damaged_frames + 1);
    for r in damage {
        assert!(
            r.intersect(Rectangle::from_coords(20, 20, 90, 70)).is_some()
                || r.intersect(Rectangle::from_coords(120, 100, 220, 180)).is_some()
        );
    }
}

#[test]
fn cursor_composes_with_clip_alpha_and_hides_outside_or_under_overlay() {
    let image = CursorImage::solid(4, 4, [255, 0, 0, 255]);
    let mut cursor = SoftwareCursor::new(image, Point::new(10, 10), SCREEN)
        .with_clip(Rectangle::from_coords(0, 0, 200, 200))
        .with_alpha(0.5)
        .with_tile(Some(tile(AtlasKind::Polychrome, 4, 4, 4, 4)));
    let mut model = CompositionModel::new(SCREEN);
    model.cursor = Some(cursor.clone());
    let frame = model.compose();
    let placement = frame.cursor.expect("cursor placement");
    assert_eq!(placement.bounds, Rectangle::from_coords(10, 10, 14, 14));
    assert_eq!(placement.clips, vec![Rectangle::from_coords(10, 10, 14, 14)]);
    assert_eq!(placement.alpha, 0.5);
    let last = frame.scene.primitives().last().expect("cursor primitive");
    match last {
        ScenePrimitive::PolychromeSprite(sprite) => {
            assert_eq!(sprite.bounds, Rectangle::from_coords(10, 10, 14, 14));
            assert_eq!(sprite.clip, Rectangle::from_coords(10, 10, 14, 14));
            assert_eq!(sprite.opacity, 0.5);
            assert_eq!(sprite.tile, tile(AtlasKind::Polychrome, 4, 4, 4, 4));
        }
        other => panic!("expected cursor sprite, got {other:?}"),
    }

    // Cursor clipped at the screen edge.
    cursor.clip = SCREEN;
    cursor.position = Point::new(318, 10);
    let frame = CompositionModel { cursor: Some(cursor.clone()), ..model.clone() }.compose();
    let placement = frame.cursor.expect("clipped cursor");
    assert_eq!(placement.clips, vec![Rectangle::from_coords(318, 10, 320, 14)]);

    // Entirely outside the screen or clip is hidden.
    cursor.position = Point::new(400, 400);
    assert!(cursor.placement(SCREEN, None).is_none());
    cursor.position = Point::new(10, 10);
    cursor.clip = Rectangle::from_coords(200, 200, 220, 220);
    assert!(cursor.placement(SCREEN, None).is_none());

    // An exclusive overlay covering the cursor hides it; a partial overlay clips it.
    cursor.clip = SCREEN;
    assert!(cursor.placement(SCREEN, Some(Rectangle::from_coords(8, 8, 20, 20))).is_none());
    let partial = cursor
        .placement(SCREEN, Some(Rectangle::from_coords(12, 10, 20, 14)))
        .expect("partially covered cursor");
    assert_eq!(partial.clips, vec![Rectangle::from_coords(10, 10, 12, 14)]);

    // Hidden flag emits nothing.
    let hidden = SoftwareCursor { visible: false, ..cursor };
    assert!(hidden.placement(SCREEN, None).is_none());
}

#[test]
fn cursor_move_damage_restores_background_without_trails() {
    let base: Vec<u8> = (0..(SCREEN.dx() * SCREEN.dy()) as usize)
        .flat_map(|i| [(i % 251) as u8, ((i * 7) % 253) as u8, ((i * 13) % 255) as u8, 255])
        .collect();
    let image = CursorImage::solid(4, 4, [255, 0, 0, 255]);
    let mut cursor = SoftwareCursor::new(image, Point::new(20, 20), SCREEN);
    let (with_a, placement_a) = composite_cursor_rgba(&base, 320, 240, SCREEN, Some(&cursor), None);
    assert!(placement_a.is_some());
    // Cursor pixels are red, background elsewhere unchanged.
    let at = |buf: &[u8], x: i32, y: i32| {
        let off = (y as usize * 320 + x as usize) * 4;
        [buf[off], buf[off + 1], buf[off + 2]]
    };
    assert_eq!(at(&with_a, 21, 21), [255, 0, 0]);
    assert_eq!(at(&with_a, 0, 0), at(&base, 0, 0));

    cursor.position = Point::new(80, 60);
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    let mut model = CompositionModel::new(SCREEN);
    model.cursor = Some(SoftwareCursor::new(
        CursorImage::solid(4, 4, [255, 0, 0, 255]),
        Point::new(20, 20),
        SCREEN,
    ));
    assert_eq!(tracker.update(&model), vec![SCREEN]);
    model.cursor = Some(cursor.clone());
    let damage = tracker.update(&model);
    assert!(
        damage.iter().any(|r| r.intersect(Rectangle::from_coords(20, 20, 24, 24)).is_some()),
        "{damage:?}"
    );
    assert!(
        damage.iter().any(|r| r.intersect(Rectangle::from_coords(80, 60, 84, 64)).is_some()),
        "{damage:?}"
    );
    assert!(damage.iter().all(|r| r.intersect(Rectangle::from_coords(20, 20, 84, 64)).is_some()));

    // Recompositing from the base gives a clean frame with no old cursor trail.
    let (clean, clean_placement) = composite_cursor_rgba(&base, 320, 240, SCREEN, None, None);
    assert!(clean_placement.is_none());
    assert_eq!(clean, base);
    let (with_b, _) = composite_cursor_rgba(&base, 320, 240, SCREEN, Some(&cursor), None);
    for y in 20..24 {
        for x in 20..24 {
            assert_eq!(
                at(&with_b, x, y),
                at(&base, x, y),
                "old cursor position restored at {x},{y}"
            );
        }
    }
    let stale: Vec<(i32, i32)> = (0..240)
        .flat_map(|y| (0..320).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            at(&with_b, x, y) == [255, 0, 0]
                && !Rectangle::from_coords(80, 60, 84, 64).contains(Point::new(x, y))
        })
        .collect();
    assert!(stale.is_empty(), "stale cursor pixels: {:?}", &stale[..stale.len().min(8)]);
    let (half, _) =
        composite_cursor_rgba(&base, 320, 240, SCREEN, Some(&cursor.clone().with_alpha(0.5)), None);
    let off = (61usize * 320 + 81usize) * 4;
    assert_ne!(&half[off..off + 3], &[255, 0, 0]);
    assert_ne!(&half[off..off + 3], &base[off..off + 3]);
}

#[test]
fn resize_updates_bounds_clips_and_damage_without_stale_content() {
    let mut model = CompositionModel::new(SCREEN);
    let mut win = CompositionLayer::new(1, Rectangle::from_coords(20, 20, 120, 100));
    win.push(quad(Rectangle::from_coords(20, 20, 120, 100), Color::RED));
    win.push(quad(Rectangle::from_coords(140, 20, 160, 40), Color::GREEN)); // stale content beyond new clip
    win.revision = 1;
    model.push_layer(win);
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    assert_eq!(tracker.update(&model), vec![SCREEN]);

    // Resize smaller: bounds and clips update and content outside the new clip disappears.
    if let Some(win) = model.layers.first_mut() {
        win.bounds = Rectangle::from_coords(40, 40, 140, 120);
        win.clip = win.bounds;
        win.revision = 2;
        win.primitives = vec![quad(Rectangle::from_coords(40, 40, 140, 120), Color::BLUE)];
    }
    let damage = tracker.update(&model);
    assert!(damage.iter().any(|r| r.intersect(Rectangle::from_coords(20, 20, 120, 100)).is_some()));
    assert!(damage.iter().any(|r| r.intersect(Rectangle::from_coords(40, 40, 140, 120)).is_some()));
    let frame = model.compose();
    assert!(colors_in(&frame.scene).iter().all(|c| *c != Color::GREEN.0 && *c != Color::RED.0));
    assert!(colors_in(&frame.scene).contains(&Color::BLUE.0));
    for p in frame.scene.primitives() {
        if let ScenePrimitive::Quad(q) = p {
            assert!(Rectangle::from_coords(40, 40, 140, 120).contains_rect(q.clip));
        }
    }
    // Fresh composition matches incremental composition (no stale frame content).
    assert_eq!(frame.scene, model.compose().scene);
}

struct RecordingMali {
    state: Rc<RefCell<RecordingState>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MaliEvent {
    WriteBo(u32),
    Submit(u64),
    Wait(u64),
    WaitDisplayRelease(u64),
    Flip(u32, u64),
    FreeBo(u32),
}

#[derive(Default)]
struct RecordingState {
    fail_submit: bool,
    fail_reset: bool,
    fail_display_release: bool,
    next_id: u32,
    next_fence: u64,
    bos: HashSet<u32>,
    busy: Vec<(u32, u64)>,
    waited: Vec<u64>,
    display_waited: Vec<u64>,
    submits: Vec<MaliSubmit>,
    flips: Vec<(u32, u64)>,
    resets: u32,
    events: Vec<MaliEvent>,
}

impl r9_gpui::MaliDevice for RecordingMali {
    fn info(&mut self) -> Result<r9_gpui::MaliDeviceInfo, PresenterError> {
        Ok(r9_gpui::MaliDeviceInfo { width: 320, height: 240, pitch: 320 * 4, refresh_hz: 60 })
    }

    fn alloc_bo(&mut self, size: u32, _align: u32) -> Result<r9_gpui::MaliBo, PresenterError> {
        let mut st = self.state.borrow_mut();
        st.next_id += 1;
        let id = st.next_id;
        st.bos.insert(id);
        Ok(r9_gpui::MaliBo { id, size })
    }

    fn free_bo(&mut self, bo: &r9_gpui::MaliBo) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        assert!(st.bos.remove(&bo.id), "double free or unknown BO");
        st.events.push(MaliEvent::FreeBo(bo.id));
        Ok(())
    }

    fn write_bo(
        &mut self,
        bo: &r9_gpui::MaliBo,
        _offset: u32,
        _data: &[u8],
    ) -> Result<(), PresenterError> {
        self.state.borrow_mut().events.push(MaliEvent::WriteBo(bo.id));
        Ok(())
    }

    fn read_bo(
        &mut self,
        _bo: &r9_gpui::MaliBo,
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
            "target {} reused before its fence was waited",
            submit.target.id
        );
        st.next_fence += 1;
        let fence = st.next_fence;
        st.busy.push((submit.target.id, fence));
        st.submits.push(submit.clone());
        st.events.push(MaliEvent::Submit(fence));
        Ok(fence)
    }

    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        st.waited.push(fence);
        st.events.push(MaliEvent::Wait(fence));
        st.busy.retain(|(_, pending)| *pending > fence);
        Ok(())
    }

    fn wait_display_release(&mut self, fence: u64) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        st.display_waited.push(fence);
        st.events.push(MaliEvent::WaitDisplayRelease(fence));
        if st.fail_display_release {
            return Err(PresenterError::Io(std::io::Error::other(
                "mali: display release fences unavailable",
            )));
        }
        Ok(())
    }

    fn flip(&mut self, slot: u32, fence: u64) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        st.flips.push((slot, fence));
        st.events.push(MaliEvent::Flip(slot, fence));
        Ok(())
    }

    fn reset(&mut self) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        st.resets += 1;
        st.busy.clear();
        if st.fail_reset {
            return Err(PresenterError::Io(std::io::Error::other("mock reset failure")));
        }
        Ok(())
    }
}

#[test]
fn mali_presenter_triple_buffer_waits_fence_before_reusing_target() {
    let state = Rc::new(RefCell::new(RecordingState::default()));
    let device = RecordingMali { state: Rc::clone(&state) };
    let mut presenter = MaliPresenter::new_with_config(
        Box::new(device),
        320,
        240,
        MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
    )
    .expect("triple-buffered presenter");
    let scene = Scene::new(SCREEN);
    let mut targets = Vec::new();
    for i in 0..6 {
        let frame = presenter.render(&scene).expect("frame");
        let Presentation::MaliSlot { slot: id, fence } = frame.presentation else {
            panic!("expected MaliSlot presentation, got {:?}", frame.presentation);
        };
        assert_eq!(fence, i + 1);
        targets.push(id);
        assert_eq!(frame.fence, Some(i + 1));
    }
    assert_eq!(targets[0], targets[3], "round-robin reuses the first target");
    assert_eq!(targets[1], targets[4]);
    assert_eq!(targets[2], targets[5]);
    assert_eq!(targets[0], targets[1] - 1);
    assert_eq!(targets[1], targets[2] - 1);
    let st = state.borrow();
    assert_eq!(st.waited, vec![1, 2, 3]);
    assert_eq!(st.display_waited, vec![1, 2, 3]);
    assert_eq!(st.submits.len(), 6);
    assert_eq!(st.flips.len(), 6);
    assert_eq!(presenter.target_resources(), targets[..3].to_vec());
    let wait_pos = st
        .events
        .iter()
        .position(|event| *event == MaliEvent::Wait(1))
        .expect("GPU fence wait before reuse");
    let release_pos = st
        .events
        .iter()
        .position(|event| *event == MaliEvent::WaitDisplayRelease(1))
        .expect("display release wait before reuse");
    let submit_pos = st
        .events
        .iter()
        .position(|event| *event == MaliEvent::Submit(4))
        .expect("reused target submit");
    assert!(
        wait_pos < release_pos && release_pos < submit_pos,
        "reusing a presented slot must wait GPU fence then display release before submit: {:?}",
        st.events
    );
    drop(st);

    let ownership = presenter.target_ownership();
    assert_eq!(ownership.len(), 3);
    for (index, entry) in ownership.iter().enumerate() {
        let fence = index as u64 + 4;
        assert_eq!(entry.state, SwapchainSlotState::Presented { fence });
        assert_eq!(entry.pending_fence, Some(fence));
        assert_eq!(entry.display_fence, Some(fence));
        assert_eq!(entry.uses, 2);
    }
    let swap = presenter.swapchain();
    assert_eq!(swap.presentations(), 6);
    assert_eq!(swap.releases(), 3);
    assert_eq!(swap.stalls(), 3, "each reuse awaits release instead of queuing");

    // Every render paints and flips the complete target exactly once.
    let frame = presenter.render(&scene).expect("full frame");
    assert_eq!(frame.presentation, Presentation::MaliSlot { slot: targets[0], fence: 7 });
    assert_eq!((frame.width, frame.height), (320, 240));
    let st = state.borrow();
    assert_eq!(st.submits.len(), 7);
    assert_eq!(st.flips.len(), 7);
    assert_eq!(st.waited, vec![1, 2, 3, 4]);
    assert_eq!(st.display_waited, vec![1, 2, 3, 4]);
    drop(st);
    let stats = presenter.stats();
    assert_eq!(stats.render_calls, 7);
    assert_eq!(stats.frames_rendered, 7);
    assert_eq!(stats.flips, 7);
    assert_eq!(stats.display_releases_waited, 4);
}

#[test]
fn mali_deferred_shared_atlas_update_waits_in_flight_frames_before_atlas_writes() {
    let state = Rc::new(RefCell::new(RecordingState::default()));
    let device = RecordingMali { state: Rc::clone(&state) };
    let atlas = GlyphAtlas::shared_with_size(1, 2, 1024, 1024);
    let mut presenter = MaliPresenter::with_shared_atlas_and_config(
        Box::new(device),
        320,
        240,
        MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
        atlas.clone(),
    )
    .expect("deferred shared-atlas presenter");
    let empty_scene = Scene::new(SCREEN);
    let frame0 = presenter.render(&empty_scene).expect("frame 0");
    let Presentation::MaliSlot { slot: slot0, fence: fence0 } = frame0.presentation else {
        panic!("expected MaliSlot, got {:?}", frame0.presentation);
    };
    assert_eq!(fence0, 1);
    assert!(state.borrow().waited.is_empty(), "deferred frame 0 remains in flight");

    let tile = atlas
        .borrow_mut()
        .insert(GlyphKey::new(1, 65, 16, AtlasKind::Monochrome), 4, 4, &[0xAA; 16])
        .expect("shared atlas tile");
    let mut scene = Scene::new(SCREEN);
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(4, 4, 8, 8),
        tile,
        Color::WHITE,
    )));
    state.borrow_mut().events.clear();
    let frame1 = presenter.render(&scene).expect("frame 1 with shared-atlas upload");
    let Presentation::MaliSlot { slot: slot1, fence: fence1 } = frame1.presentation else {
        panic!("expected MaliSlot, got {:?}", frame1.presentation);
    };
    assert_eq!(fence1, 2);
    assert_eq!(slot1, slot0 + 1, "target rotation is preserved");
    {
        let st = state.borrow();
        let wait_pos = st
            .events
            .iter()
            .position(|event| *event == MaliEvent::Wait(1))
            .unwrap_or_else(|| panic!("earlier frame fence was not waited: {:?}", st.events));
        let write_pos = st
            .events
            .iter()
            .position(|event| matches!(event, MaliEvent::WriteBo(_)))
            .unwrap_or_else(|| panic!("atlas BO was not written: {:?}", st.events));
        assert!(
            wait_pos < write_pos,
            "wait_fence for the in-flight frame must precede the shared-atlas write_bo: {:?}",
            st.events
        );
        assert!(
            st.events[write_pos..]
                .iter()
                .all(|event| !matches!(event, MaliEvent::Wait(_))),
            "atlas writes must not be followed by an extra wait before submit: {:?}",
            st.events
        );
        assert_eq!(st.waited, vec![1]);
        assert_eq!(st.submits.len(), 2);
    }
    assert_eq!(presenter.stats().fences_waited, 1);
    assert_eq!(frame1.atlas_uploads, 1);

    // The waited target's pending fence was cleared; later frames keep the
    // same round-robin schedule without repeating the wait.
    let frame2 = presenter.render(&empty_scene).expect("frame 2");
    assert_eq!(frame2.presentation, Presentation::MaliSlot { slot: slot0 + 2, fence: 3 });
    assert_eq!(state.borrow().waited, vec![1]);
}

#[test]
fn sustained_mali_textured_composition_bounds_scheduled_damage_and_draws() {
    let state = Rc::new(RefCell::new(RecordingState::default()));
    let device = RecordingMali { state: Rc::clone(&state) };
    let mut presenter = MaliPresenter::new_with_config(
        Box::new(device),
        320,
        240,
        MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
    )
    .expect("triple-buffered presenter");
    let mono_key = GlyphKey::new(1, 65, 16, AtlasKind::Monochrome);
    let poly_key = GlyphKey::new(2, 66, 16, AtlasKind::Polychrome);
    let mono = presenter.atlas_mut().insert(mono_key, 8, 8, &[0xAA; 64]).expect("mono tile");
    let poly = presenter.atlas_mut().insert(poly_key, 8, 8, &[0xCC; 8 * 8 * 4]).expect("poly tile");
    let cursor = SoftwareCursor::new(
        CursorImage::solid(4, 4, [255, 255, 255, 255]),
        Point::new(30, 30),
        SCREEN,
    )
    .with_tile(Some(tile(AtlasKind::Polychrome, 24, 24, 4, 4)));

    let mut model = CompositionModel::new(SCREEN);
    let mut base = CompositionLayer::new(0, SCREEN).with_revision(1);
    base.push(quad(SCREEN, Color::BLACK));
    model.push_layer(base);
    let mut bounds = Rectangle::from_coords(20, 20, 160, 130);
    let mut revision = 1u64;
    model.push_layer({
        let mut win = CompositionLayer::new(1, bounds).with_opaque(false).with_revision(revision);
        win.push_shadow(Shadow::new(
            Rectangle::from_coords(
                bounds.min.x - 4,
                bounds.min.y - 4,
                bounds.max.x + 4,
                bounds.max.y + 4,
            ),
            Color::rgba(0, 0, 0, 100),
            3.0,
        ));
        win.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(bounds, poly)));
        win.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
            Rectangle::from_coords(
                bounds.min.x + 8,
                bounds.min.y + 8,
                bounds.min.x + 40,
                bounds.min.y + 32,
            ),
            mono,
            Color::WHITE,
        )));
        win
    });
    model.push_layer(layer(2, Rectangle::from_coords(140, 80, 220, 160), Color::BLUE));
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    let mut frames = 0usize;
    let mut max_scheduled_damage_rects = 0usize;
    let mut max_draw_calls = 0usize;
    let mut atlas_updates = 0usize;
    for frame_idx in 0..120i32 {
        let step = frame_idx % 10;
        if step == 0 {
            let dx = (frame_idx / 10 % 4) * 10;
            bounds = Rectangle::from_coords(20 + dx, 20, 160 + dx, 130);
            revision += 1;
            if let Some(win) = model.layers.get_mut(1) {
                win.bounds = bounds;
                win.clip = bounds;
                win.revision = revision;
                win.primitives = vec![
                    ScenePrimitive::PolychromeSprite(PolychromeSprite::new(bounds, poly)),
                    ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
                        Rectangle::from_coords(
                            bounds.min.x + 8,
                            bounds.min.y + 8,
                            bounds.min.x + 40,
                            bounds.min.y + 32,
                        ),
                        mono,
                        Color::WHITE,
                    )),
                ];
            }
        }
        if step == 2 {
            bounds = Rectangle::from_coords(
                bounds.min.x,
                bounds.min.y,
                bounds.min.x + 110,
                bounds.min.y + 90,
            );
            revision += 1;
            if let Some(win) = model.layers.get_mut(1) {
                win.bounds = bounds;
                win.clip = bounds;
                win.revision = revision;
                win.primitives =
                    vec![ScenePrimitive::PolychromeSprite(PolychromeSprite::new(bounds, poly))];
            }
        }
        if step == 4 {
            model.sweep = Some(SweepOverlay::new(
                Rectangle::from_coords(30 + frame_idx % 40, 30, 170, 130),
                2,
                Color::GREEN,
            ));
        }
        if step == 6 {
            model.sweep = None;
        }
        if step == 7 {
            model.cursor = Some(
                cursor.clone().with_position(Point::new(30 + frame_idx % 80, 30 + frame_idx % 50)),
            );
        }
        if step == 8 {
            let patch = [(frame_idx & 0xFF) as u8, 0x11, 0x22, 0xFF];
            presenter.atlas_mut().update_region(poly_key, 0, 0, 1, 1, &patch).expect("atlas patch");
            atlas_updates += 1;
            tracker.invalidate(Rectangle::from_coords(
                bounds.min.x,
                bounds.min.y,
                bounds.min.x + 20,
                bounds.min.y + 20,
            ));
            if let Some(win) = model.layers.get_mut(1) {
                win.revision += 1;
                revision = win.revision;
            }
        }
        if step == 9
            && let Some(win) = model.layers.get_mut(1)
        {
            win.revision += 1;
            revision = win.revision;
        }
        let damage = tracker.update(&model);
        let _ = revision;
        if damage.is_empty() {
            continue;
        }
        max_scheduled_damage_rects = max_scheduled_damage_rects.max(damage.len());
        assert!(
            damage.len() <= DamagePolicy::default().max_rects || damage == vec![SCREEN],
            "{damage:?}"
        );
        let composed = model.compose();
        let frame = presenter.render(&composed.scene).expect("mali textured frame");
        assert!(!frame.software);
        assert_eq!((frame.width, frame.height), (320, 240));
        max_draw_calls = max_draw_calls.max(frame.draw_calls);
        assert!(frame.draw_calls <= 24, "draw calls bounded: {}", frame.draw_calls);
        frames += 1;
    }
    assert!(frames > 45 && frames < 120, "idle frames skipped: {frames}");
    let stats = presenter.stats();
    assert_eq!(stats.frames_rendered, frames as u64);
    assert!(stats.atlas_uploads >= 2 + atlas_updates as u64);
    assert_eq!(state.borrow().submits.len(), frames);
    assert_eq!(state.borrow().flips.len(), frames);
    assert!(max_scheduled_damage_rects <= DamagePolicy::default().max_rects);
    assert!(max_draw_calls <= 24);
    assert_eq!(tracker.stats().updates, 120);
    assert_eq!(tracker.stats().damaged_frames, frames as u64);
}

#[test]
fn mali_presenter_default_single_buffer_keeps_synchronous_contract() {
    let (device, state) = MockMaliDevice::new();
    let mut presenter = MaliPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    assert_eq!(presenter.target_resources(), vec![2]);
    let scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    let frame = presenter.render(&scene).expect("frame");
    assert_eq!(frame.presentation, Presentation::MaliSlot { slot: 2, fence: 1 });
    assert_eq!(frame.fence, Some(1));
    let st = state.borrow();
    assert_eq!(st.waited, vec![1]);
    assert_eq!(st.flips, vec![(2, 1)]);
    assert_eq!(st.allocs.len(), 4);
}

#[test]
fn mali_presenter_resize_waits_and_releases_all_triple_buffer_targets() {
    let state = Rc::new(RefCell::new(RecordingState::default()));
    let device = RecordingMali { state: Rc::clone(&state) };
    let mut presenter = MaliPresenter::new_with_config(
        Box::new(device),
        320,
        240,
        MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
    )
    .expect("presenter");
    let scene = Scene::new(SCREEN);
    presenter.render(&scene).expect("frame 0");
    presenter.render(&scene).expect("frame 1");
    assert!(state.borrow().waited.is_empty());
    let old_targets = presenter.target_resources();
    presenter.resize(160, 120).expect("resize");
    {
        let st = state.borrow();
        assert_eq!(st.waited, vec![1, 2], "pending fences waited before freeing old targets");
        assert_eq!(
            st.display_waited,
            vec![1, 2],
            "display release awaited for every presented target before resize free"
        );
        let first_free = st
            .events
            .iter()
            .position(|event| matches!(event, MaliEvent::FreeBo(_)))
            .expect("old target free");
        for target in &old_targets {
            let free_pos = st
                .events
                .iter()
                .position(|event| *event == MaliEvent::FreeBo(*target))
                .expect("old target BO freed");
            assert!(first_free <= free_pos);
        }
        let last_release = st
            .events
            .iter()
            .rposition(|event| matches!(event, MaliEvent::WaitDisplayRelease(_)))
            .expect("display release waits");
        assert!(
            last_release < first_free,
            "all displayed targets awaited before any old BO is freed: {:?}",
            st.events
        );
    }
    assert_eq!(presenter.device_info().width, 320);
    let frame = presenter.render(&scene).expect("frame after resize");
    assert_eq!((frame.width, frame.height), (160, 120));
    assert_eq!(presenter.target_resources().len(), 3);
    assert_eq!(presenter.stats().target_reallocations, 1);
    // Old target BOs were freed, new ones allocated.
    assert_eq!(state.borrow().bos.len(), 3 + 1 + 2, "three targets + pipeline + two atlases");
}

#[test]
fn swapchain_never_reuses_a_buffer_before_fence_release() {
    let mut swap = FrameSwapchain::new(3);
    let s0 = swap.acquire().expect("slot 0");
    let s1 = swap.acquire().expect("slot 1");
    let s2 = swap.acquire().expect("slot 2");
    assert_eq!((s0, s1, s2), (0, 1, 2));
    assert!(swap.acquire().is_none(), "all three buffers are owned");
    assert_eq!(swap.stalls(), 1);
    assert_eq!(swap.state(s0), Some(SwapchainSlotState::Acquired));
    swap.submit(s0, 1).expect("submit 0");
    swap.present(s0, 1).expect("present 0");
    assert_eq!(swap.state(s0), Some(SwapchainSlotState::Presented { fence: 1 }));
    assert!(swap.acquire().is_none(), "presented slot is not reusable before release");
    assert!(matches!(swap.release(s0, 0), Err(SwapchainError::StaleFence)));
    assert!(matches!(swap.release(s0, 1), Ok(())));
    assert_eq!(swap.state(s0), Some(SwapchainSlotState::Free));
    let again = swap.acquire().expect("released slot");
    assert_eq!(again, s0);

    // A stale release fence must not free a newer presentation on the same slot.
    swap.submit(again, 2).expect("submit 2");
    swap.present(again, 2).expect("present 2");
    assert!(matches!(swap.release(again, 1), Err(SwapchainError::StaleFence)));
    assert_eq!(swap.state(again), Some(SwapchainSlotState::Presented { fence: 2 }));
    swap.release(again, 2).expect("release 2");
    assert_eq!(swap.state(again), Some(SwapchainSlotState::Free));

    // Unpresented frames retire only at their matching GPU fence; abandoned
    // acquisitions return to Free.
    let slot = swap.acquire().expect("slot for unpresented frame");
    swap.submit(slot, 3).expect("submit 3");
    assert!(matches!(swap.complete_unpresented(slot, 2), Err(SwapchainError::StaleFence)));
    swap.complete_unpresented(slot, 3).expect("complete unpresented");
    assert_eq!(swap.state(slot), Some(SwapchainSlotState::Free));
    let slot = swap.acquire().expect("slot for aborted frame");
    swap.abort_acquired(slot).expect("abort acquisition");
    assert_eq!(swap.state(slot), Some(SwapchainSlotState::Free));
}

#[test]
fn mali_deferred_unavailable_display_release_fails_closed() {
    let state = Rc::new(RefCell::new(RecordingState::default()));
    let device = RecordingMali { state: Rc::clone(&state) };
    let mut presenter = MaliPresenter::new_with_config(
        Box::new(device),
        320,
        240,
        MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
    )
    .expect("triple-buffered presenter");
    let scene = Scene::new(SCREEN);
    let targets = presenter.target_resources();
    for _ in 0..3 {
        presenter.render(&scene).expect("frame");
    }
    assert!(state.borrow().display_waited.is_empty(), "no reuse while slots are free");

    state.borrow_mut().fail_display_release = true;
    let err = presenter.render(&scene).expect_err("reuse requires display release");
    assert!(err.to_string().contains("mali: display release fences unavailable"), "{err}");
    {
        let st = state.borrow();
        assert_eq!(st.waited, vec![1], "GPU fence waited before requesting display release");
        assert_eq!(st.display_waited, vec![1]);
        assert_eq!(st.submits.len(), 3, "no submit over display-owned target");
        assert_eq!(st.flips.len(), 3, "no flip over display-owned target");
        assert!(st.bos.contains(&targets[0]));
    }
    let ownership = presenter.target_ownership();
    assert_eq!(ownership[0].state, SwapchainSlotState::Presented { fence: 1 });
    assert_eq!(ownership[0].display_fence, Some(1));
    assert_eq!(ownership[0].pending_fence, None);
    assert_eq!(ownership[0].uses, 1);
    let stats = presenter.stats();
    assert_eq!(stats.frames_rendered, 3);
    assert_eq!(stats.render_failures, 1);
    assert_eq!(stats.display_releases_waited, 0);
    assert_eq!(stats.display_release_failures, 1);
    assert_eq!(presenter.swapchain().releases(), 0);

    let before_bos = state.borrow().bos.clone();
    let err = presenter.resize(160, 120).expect_err("resize must not free displayed targets");
    assert!(err.to_string().contains("mali: display release fences unavailable"), "{err}");
    {
        let st = state.borrow();
        assert_eq!(st.bos, before_bos, "no BO freed or allocated while release unavailable");
        assert!(st.events.iter().all(|event| !matches!(event, MaliEvent::FreeBo(_))));
    }
    assert_eq!(presenter.device_info().width, 320);
    assert_eq!(presenter.target_resources(), targets);

    // Once release is available, the oldest presented slot is reused.
    state.borrow_mut().fail_display_release = false;
    let frame = presenter.render(&scene).expect("release recovered");
    assert_eq!(frame.presentation, Presentation::MaliSlot { slot: targets[0], fence: 4 });
    let ownership = presenter.target_ownership();
    assert_eq!(ownership[0].state, SwapchainSlotState::Presented { fence: 4 });
    assert_eq!(ownership[0].display_fence, Some(4));
    assert_eq!(ownership[0].uses, 2);
}

#[test]
fn damage_tracker_accumulates_moves_typing_cursor_sweep_and_resize_with_minimal_redraws() {
    let mut model = CompositionModel::new(SCREEN);
    let mut win = CompositionLayer::new(1, Rectangle::from_coords(20, 20, 140, 100));
    win.push(quad(Rectangle::from_coords(20, 20, 140, 100), Color::RED));
    win.revision = 1;
    let mut top = CompositionLayer::new(2, Rectangle::from_coords(100, 60, 220, 160));
    top.push(quad(Rectangle::from_coords(100, 60, 220, 160), Color::BLUE));
    top.revision = 1;
    model.push_layer(win).push_layer(top);
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    assert_eq!(tracker.update(&model), vec![SCREEN]);
    assert!(tracker.update(&model).is_empty(), "unchanged frame skips redraw");

    // Typing invalidation on a partially visible window is clipped to its visible portion.
    tracker.invalidate(Rectangle::from_coords(110, 80, 130, 90));
    let typing = tracker.update(&model);
    assert_eq!(typing, vec![Rectangle::from_coords(110, 80, 130, 90)]);

    // Move a window: old and new visible extents are damaged and merged when touching.
    if let Some(win) = model.layers.first_mut() {
        win.bounds = Rectangle::from_coords(30, 20, 150, 100);
        win.revision = 2;
        win.primitives = vec![quad(Rectangle::from_coords(30, 20, 150, 100), Color::GREEN)];
    }
    let moved = tracker.update(&model);
    assert!(!moved.is_empty());
    assert!(moved.iter().all(|r| r != &SCREEN));

    // Cursor move adds cursor damage and still renders one damaged frame.
    model.cursor = Some(SoftwareCursor::new(
        CursorImage::solid(4, 4, [1, 2, 3, 255]),
        Point::new(50, 50),
        SCREEN,
    ));
    let cursor_damage = tracker.update(&model);
    assert!(
        cursor_damage.iter().any(|r| r.intersect(Rectangle::from_coords(50, 50, 54, 54)).is_some())
    );

    // Sweep preview update adds overlay damage.
    model.sweep =
        Some(SweepOverlay::new(Rectangle::from_coords(40, 40, 180, 120), 2, Color::WHITE));
    let sweep_damage = tracker.update(&model);
    assert!(
        sweep_damage
            .iter()
            .any(|r| r.intersect(Rectangle::from_coords(40, 40, 180, 120)).is_some())
    );

    // Resize and relayout invalidates old and new bounds.
    if let Some(win) = model.layers.first_mut() {
        win.bounds = Rectangle::from_coords(10, 10, 90, 70);
        win.clip = win.bounds;
        win.revision = 3;
        win.primitives = vec![quad(Rectangle::from_coords(10, 10, 90, 70), Color::WHITE)];
    }
    let resized = tracker.update(&model);
    assert!(resized.iter().any(|r| r.intersect(Rectangle::from_coords(10, 10, 90, 70)).is_some()));
    let stats = tracker.stats();
    assert_eq!(stats.updates, 7);
    assert_eq!(stats.damaged_frames, 6, "one unchanged update produced no redraw");
    assert!(stats.full_repaints <= 2);
    assert!(stats.total_damage_rects <= 8 * stats.damaged_frames);
}

#[test]
fn fully_occluded_content_change_does_not_damage_or_redraw() {
    let mut model = CompositionModel::new(SCREEN);
    let mut low = CompositionLayer::new(1, Rectangle::from_coords(20, 20, 120, 120));
    low.push(quad(Rectangle::from_coords(20, 20, 120, 120), Color::RED));
    low.revision = 1;
    let top = layer(2, Rectangle::from_coords(20, 20, 120, 120), Color::BLUE);
    model.push_layer(low).push_layer(top);
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    tracker.update(&model);
    if let Some(low) = model.layers.first_mut() {
        low.revision = 2;
        low.primitives = vec![quad(Rectangle::from_coords(20, 20, 120, 120), Color::GREEN)];
    }
    assert!(
        tracker.update(&model).is_empty(),
        "occluded window repaint produces no damage and no redraw"
    );
    let frame = model.compose();
    assert!(!colors_in(&frame.scene).contains(&Color::GREEN.0));
    assert!(colors_in(&frame.scene).contains(&Color::BLUE.0));
}

#[test]
fn sustained_textured_composition_is_bounded_and_matches_fresh_composes() {
    let mono = tile(AtlasKind::Monochrome, 1, 1, 8, 8);
    let poly = tile(AtlasKind::Polychrome, 16, 16, 8, 8);
    let mut model = CompositionModel::new(SCREEN);
    let mut win_a = CompositionLayer::new(1, Rectangle::from_coords(10, 10, 120, 90));
    win_a.push_shadow(Shadow::new(
        Rectangle::from_coords(6, 6, 126, 96),
        Color::rgba(0, 0, 0, 120),
        3.0,
    ));
    win_a.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(10, 10, 120, 90),
        poly,
    )));
    win_a.revision = 1;
    let mut win_b = CompositionLayer::new(2, Rectangle::from_coords(80, 60, 230, 180));
    win_b.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(80, 60, 230, 180),
        Color::BLUE,
    )));
    win_b.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(90, 70, 130, 110),
        mono,
        Color::WHITE,
    )));
    win_b.revision = 1;
    let mut cursor = SoftwareCursor::new(
        CursorImage::solid(4, 4, [255, 255, 255, 255]),
        Point::new(40, 40),
        SCREEN,
    )
    .with_tile(Some(tile(AtlasKind::Polychrome, 24, 24, 4, 4)));
    model.push_layer(win_a).push_layer(win_b);
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    let policy = DamagePolicy::default();
    let mut swap = FrameSwapchain::new(3);
    let mut in_flight: Vec<(u64, u32)> = Vec::new();
    let mut damaged_frames = 0usize;
    let mut total_primitives = 0usize;
    let mut total_damage_rects = 0usize;

    for frame_idx in 0..120u64 {
        // Move and resize windows, toggle occlusion, sweep preview and cursor.
        let step = frame_idx % 12;
        if step == 0
            && let Some(win) = model.layers.get_mut(1)
        {
            let x = 80 + (frame_idx as i32 % 40);
            win.bounds = Rectangle::from_coords(x, 60, x + 150, 180);
            win.revision += 1;
            win.primitives = vec![quad(win.bounds, Color::BLUE)];
        }
        if step == 3
            && let Some(win) = model.layers.first_mut()
        {
            win.bounds = Rectangle::from_coords(10, 10, 90, 70);
            win.clip = win.bounds;
            win.revision += 1;
        }
        if step == 5 {
            model.sweep = Some(SweepOverlay::new(
                Rectangle::from_coords(20 + (frame_idx as i32 % 60), 20, 150, 120),
                2,
                Color::GREEN,
            ));
        }
        if step == 7 {
            model.sweep = None;
        }
        if step == 8 {
            cursor.position =
                Point::new(40 + (frame_idx as i32 % 100), 40 + (frame_idx as i32 % 50));
            model.cursor = Some(cursor.clone());
        }
        if step == 10 {
            // Typing/atlas style damage on a visible region.
            tracker.invalidate(Rectangle::from_coords(90, 70, 110, 80));
        }
        if step == 11 {
            // Keep cursor motion periodic.
            cursor.position = Point::new(40, 40);
            model.cursor = Some(cursor.clone());
        }

        let damage = tracker.update(&model);
        if damage.is_empty() {
            continue;
        }
        damaged_frames += 1;
        total_damage_rects += damage.len();
        assert!(damage.len() <= policy.max_rects || damage == vec![SCREEN]);
        assert!(damage.iter().all(|r| SCREEN.contains_rect(*r) && !r.is_empty()));

        // A swapchain slot must be acquired/released; keep three frames at most in flight.
        let slot = loop {
            if let Some(slot) = swap.acquire() {
                break slot;
            }
            // Release the oldest presented buffer at its fence.
            let released = in_flight.remove(0);
            swap.release(released.1, released.0).expect("release fence");
        };
        let fence = frame_idx + 1;
        swap.submit(slot, fence).expect("submit slot");
        swap.present(slot, fence).expect("present slot");
        in_flight.push((fence, slot));
        if in_flight.len() == 2 {
            let released = in_flight.remove(0);
            swap.release(released.1, released.0).expect("release oldest");
        }

        let composed = model.compose();
        let fresh = model.compose();
        assert_eq!(composed.scene, fresh.scene, "frame {frame_idx} matches a fresh compose");
        total_primitives += composed.scene.primitives().len();
        assert!(
            composed.scene.primitives().len() <= 24,
            "draw list bounded at frame {frame_idx}: {}",
            composed.scene.primitives().len()
        );
        if let Some(cursor) = &composed.cursor {
            assert!(cursor.clips.iter().all(|r| SCREEN.contains_rect(*r)));
        }
    }
    assert!(damaged_frames < 120, "idle frames skipped: {damaged_frames}");
    assert!(damaged_frames > 60, "changes still paint: {damaged_frames}");
    assert!(total_damage_rects <= policy.max_rects * damaged_frames);
    let avg = total_primitives / damaged_frames.max(1);
    assert!(avg <= 16, "bounded average primitives per damaged frame: {avg}");
    let stats = tracker.stats();
    assert_eq!(stats.updates, 120);
    assert_eq!(stats.damaged_frames, damaged_frames as u64);
    assert_eq!(swap.stalls(), 0, "three buffers sustain the pipeline without stalls");
    assert!(swap.presentations() >= damaged_frames as u64);
}

#[test]
fn frame_scheduler_coalesces_bursty_requests_and_skips_idle_frames() {
    let mut scheduler = FrameScheduler::new();
    assert_eq!(scheduler.pending_depth(), 0);
    assert_eq!(scheduler.in_flight_depth(), 0);
    assert_eq!(scheduler.begin_frame(), None);
    assert_eq!(scheduler.begin_frame(), None);
    let stats = scheduler.stats();
    assert_eq!(stats.idle, 2);
    assert_eq!(stats.requested, 0);
    assert_eq!(stats.coalesced, 0);

    for _ in 0..1000 {
        scheduler.request();
    }
    assert!(scheduler.has_pending());
    assert_eq!(scheduler.pending_depth(), 1, "request queue is bounded to one pending frame");
    let stats = scheduler.stats();
    assert_eq!(stats.requested, 1000);
    assert_eq!(stats.coalesced, 999);

    let first = scheduler.begin_frame().expect("requested frame");
    assert_eq!(first.sequence, 1);
    assert!(!scheduler.has_pending());
    assert_eq!(scheduler.pending_depth(), 0);
    assert!(scheduler.is_in_flight());
    assert_eq!(scheduler.in_flight_depth(), 1);
    assert_eq!(scheduler.begin_frame(), None, "one in-flight frame at a time");
    assert_eq!(scheduler.stats().idle, 2, "busy begin_frame is not an idle skip");

    // A burst while in flight coalesces into one pending follow-up frame.
    for _ in 0..50 {
        scheduler.request();
    }
    assert_eq!(scheduler.pending_depth(), 1);
    assert_eq!(scheduler.stats().coalesced, 999 + 49);
    assert!(scheduler.complete(true));
    assert!(!scheduler.is_in_flight());
    assert_eq!(scheduler.stats().presented, 1);
    let second = scheduler.begin_frame().expect("coalesced follow-up");
    assert_eq!(second.sequence, 2);
    assert!(scheduler.complete(true));

    assert_eq!(scheduler.begin_frame(), None);
    let stats = scheduler.stats();
    assert_eq!(stats.requested, 1050);
    assert_eq!(stats.coalesced, 1048);
    assert_eq!(stats.presented, 2);
    assert_eq!(stats.dropped, 0);
    assert_eq!(stats.idle, 3);
    assert_eq!(scheduler.pending_depth(), 0);
    assert_eq!(scheduler.in_flight_depth(), 0);
}

#[test]
fn frame_scheduler_counts_dropped_and_cancelled_frames() {
    let mut scheduler = FrameScheduler::new();
    assert!(!scheduler.complete(true), "nothing in flight");
    assert!(!scheduler.cancel_pending(), "nothing pending");

    scheduler.request();
    assert!(scheduler.cancel_pending());
    assert_eq!(scheduler.pending_depth(), 0);
    assert_eq!(scheduler.begin_frame(), None);
    assert_eq!(scheduler.stats().dropped, 1);

    scheduler.request();
    let ticket = scheduler.begin_frame().expect("frame");
    assert_eq!(ticket.sequence, 1);
    scheduler.request();
    assert!(scheduler.complete(false));
    assert_eq!(scheduler.stats().dropped, 2);
    assert_eq!(scheduler.stats().presented, 0);
    assert!(scheduler.has_pending());

    let follow = scheduler.begin_frame().expect("pending follow-up");
    assert_eq!(follow.sequence, 2);
    assert!(scheduler.complete(true));
    assert_eq!(scheduler.stats().presented, 1);
    assert!(!scheduler.complete(true));
    assert_eq!(scheduler.stats().presented, 1);
    assert_eq!(scheduler.stats().dropped, 2);
    assert_eq!(scheduler.stats().idle, 1);
}
