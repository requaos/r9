//! O3 host integration tests: `WindowedDesktop` ornament ownership, visible
//! window reconciliation, drag/visibility lifecycle, exterior geometry,
//! unchanged input hit tests, and production CPU scene ordering.
//!
//! Host evidence only (in-memory surfaces, real retained manager); no physical
//! hardware claim is made.

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{
    OrnamentTheme, Ornaments, PillarFade, PillarLedges, ResolvedDesktop, Rgba, ShadowSpec,
};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use rio::desktop::{
    DragMode, PickTarget, ResizeCorner, SceneRenderer, WindowedDesktop, prepare_style,
};
use rio::effects::shadow_extent_rounded;
use rio::ornament::{
    OrnamentUpdate, OrnamentWindowSnapshot, RioOrnamentManager,
};
use rio::wallpaper::FsAssets;
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 640, 480);

fn ornaments_enabled(theme: OrnamentTheme) -> Ornaments {
    Ornaments {
        enable: true,
        dwell_delay_ms: 500,
        growth_tick_ms: 100,
        default_theme: theme,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway: false,
    }
}

fn resolved_with(ornaments: Ornaments) -> ResolvedDesktop {
    ResolvedDesktop { ornaments, ..ResolvedDesktop::default() }
}

fn make_desktop(
    ornaments: Ornaments,
    screen: Rectangle,
    rect: Rectangle,
    label: &str,
) -> (WindowedDesktop, WinId) {
    let prepared = prepare_style(&resolved_with(ornaments), &StdFontSource);
    let (mut desk, id) = WindowedDesktop::with_style(screen, prepared.style);
    desk.wm.set_geometry(id, rect);
    if let Some(win) = desk.wm.window_mut(id) {
        win.label = label.to_owned();
    }
    (desk, id)
}

fn build_snaps<'a>(
    desk: &'a WindowedDesktop,
    interacting: Option<WinId>,
) -> Vec<OrnamentWindowSnapshot<'a>> {
    let mut snaps = Vec::new();
    for (z, id) in desk.wm.visible_windows().into_iter().enumerate() {
        let Some(win) = desk.wm.window(id) else { continue };
        snaps.push(OrnamentWindowSnapshot {
            id,
            outer: win.rect.canonical(),
            z_position: z as u32,
            label: &win.label,
            interacting: interacting == Some(id),
        });
    }
    snaps
}

fn assert_same_state(desk: &WindowedDesktop, expected: &RioOrnamentManager, ids: &[WinId]) {
    assert_eq!(desk.ornament_visual_revision(), expected.visual_revision());
    assert_eq!(desk.ornaments.resource_stats(), expected.resource_stats());
    assert_eq!(desk.next_ornament_deadline(), expected.next_deadline());
    for &id in ids {
        assert_eq!(
            desk.ornaments.quads_for_window(id),
            expected.quads_for_window(id),
            "quads for window {id}"
        );
    }
}

fn sync_expected(
    desk: &mut WindowedDesktop,
    expected: &mut RioOrnamentManager,
    interacting: Option<WinId>,
    now: u64,
) -> OrnamentUpdate {
    let screen = desk.wm.screen();
    let expected_update = {
        let snaps = build_snaps(desk, interacting);
        let reconciled = expected.reconcile(&snaps, screen, now);
        let ticked = expected.tick(now, screen);
        reconciled.merge(ticked)
    };
    let actual = desk.sync_ornaments(now);
    assert_eq!(actual, expected_update, "ornament update differs at {now}");
    let ids: Vec<WinId> = desk.wm.windows().keys().copied().collect();
    assert_same_state(desk, expected, &ids);
    actual
}

fn ensure_art(
    desk: &mut WindowedDesktop,
    mut now: u64,
    id: WinId,
    max_deadlines: usize,
) -> (u64, OrnamentUpdate) {
    if !desk.ornaments.quads_for_window(id).is_empty() {
        return (now, OrnamentUpdate::default());
    }
    for _ in 0..max_deadlines {
        let Some(deadline) = desk.next_ornament_deadline() else { break };
        now = deadline.max(now);
        let last = desk.sync_ornaments(now);
        if !desk.ornaments.quads_for_window(id).is_empty() {
            return (now, last);
        }
    }
    panic!("window {id} produced no ornament art within {max_deadlines} deadlines");
}

fn ensure_art_all(
    desk: &mut WindowedDesktop,
    mut now: u64,
    ids: &[WinId],
    max_deadlines: usize,
) -> u64 {
    for _ in 0..max_deadlines {
        if ids
            .iter()
            .all(|&id| !desk.ornaments.quads_for_window(id).is_empty())
        {
            return now;
        }
        let Some(deadline) = desk.next_ornament_deadline() else { break };
        now = deadline.max(now);
        desk.sync_ornaments(now);
    }
    panic!("windows {ids:?} did not all produce ornament art");
}

fn assert_quads_exterior(quads: &[rio::ornament::OrnamentQuad], owner: Rectangle, screen: Rectangle) {
    let owner = owner.canonical();
    let screen = screen.canonical();
    assert!(!quads.is_empty());
    for q in quads {
        assert!(!q.rect.is_empty(), "empty quad in {q:?}");
        assert!(
            q.rect.intersect(owner).is_none(),
            "quad {:?} intrudes into owner {:?}",
            q.rect,
            owner
        );
        assert!(
            screen.contains_rect(q.rect),
            "quad {:?} escapes screen {:?}",
            q.rect,
            screen
        );
    }
}

#[test]
fn windowed_desktop_config_reconciles_visible_back_to_front_and_drag_modes() {
    let config = ornaments_enabled(OrnamentTheme::ByLabel);
    let prepared = prepare_style(&resolved_with(config.clone()), &StdFontSource);
    let (mut desk, w1) = WindowedDesktop::with_style(SCREEN, prepared.style);
    desk.wm.set_geometry(w1, Rectangle::from_coords(140, 120, 380, 300));
    desk.wm.window_mut(w1).unwrap().label = "plain".into();
    let w2 = desk.alloc_term_window(Some(Rectangle::from_coords(360, 220, 600, 420)));
    desk.wm.window_mut(w2).unwrap().label = "acme".into();

    assert_eq!(desk.ornaments.config(), &desk.style.resolved.ornaments);
    assert_eq!(desk.ornaments.config(), &config);
    assert_eq!(desk.next_ornament_deadline(), None);
    assert_eq!(desk.ornament_visual_revision(), 0);

    let mut expected = RioOrnamentManager::with_config(config.clone());
    let screen = desk.wm.screen();
    let base = 10_000u64;

    let expected_reconcile = {
        let snaps = build_snaps(&desk, None);
        expected.reconcile(&snaps, screen, base)
    };
    let actual_reconcile = desk.reconcile_ornaments(base);
    assert_eq!(actual_reconcile, expected_reconcile);
    assert_same_state(&desk, &expected, &[w1, w2]);
    assert_eq!(desk.next_ornament_deadline(), Some(base + 500));

    let expected_tick = expected.tick(base, screen);
    let actual_tick = desk.tick_ornaments(base);
    assert_eq!(actual_tick, expected_tick);
    assert_same_state(&desk, &expected, &[w1, w2]);

    let update = sync_expected(&mut desk, &mut expected, None, base + 499);
    assert!(!update.visual_changed);
    assert!(desk.ornaments.quads_for_window(w1).is_empty());
    assert!(desk.ornaments.quads_for_window(w2).is_empty());

    let mut now = base + 499;
    for _ in 0..50 {
        now = desk.next_ornament_deadline().expect("dwell deadline");
        let _ = sync_expected(&mut desk, &mut expected, None, now);
        if !desk.ornaments.quads_for_window(w1).is_empty()
            && !desk.ornaments.quads_for_window(w2).is_empty()
        {
            break;
        }
    }
    assert!(!desk.ornaments.quads_for_window(w1).is_empty());
    assert!(!desk.ornaments.quads_for_window(w2).is_empty());

    now += 1;
    let _ = sync_expected(&mut desk, &mut expected, None, now);

    let orig_w2 = desk.wm.window(w2).unwrap().rect;
    desk.drag = DragMode::Moving { id: w1, offset: Point::new(2, 2), button: 1 };
    let update = sync_expected(&mut desk, &mut expected, Some(w1), now);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(w1).is_empty());
    assert!(!desk.ornaments.quads_for_window(w2).is_empty());

    desk.drag = DragMode::Resizing {
        id: w2,
        corner: ResizeCorner::SE,
        anchor: Point::new(0, 0),
        orig: orig_w2,
    };
    let update = sync_expected(&mut desk, &mut expected, Some(w2), now);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(w2).is_empty());

    desk.drag = DragMode::SweepResize {
        id: w1,
        start: Some(Point::new(1, 1)),
        current: Point::new(4, 4),
        button: 1,
    };
    let _ = sync_expected(&mut desk, &mut expected, Some(w1), now);

    desk.drag = DragMode::SweepNew {
        start: Some(Point::new(1, 1)),
        current: Point::new(4, 4),
        button: 1,
    };
    let update = sync_expected(&mut desk, &mut expected, None, now);
    assert!(!update.visual_changed);

    desk.drag = DragMode::Picking(PickTarget::Move);
    let _ = sync_expected(&mut desk, &mut expected, None, now);
}

#[test]
fn wctl_like_geometry_hide_vdesk_sticky_and_close_reconcile_ornaments() {
    let config = Ornaments {
        dwell_delay_ms: 500,
        growth_tick_ms: 100,
        ..ornaments_enabled(OrnamentTheme::Moss)
    };
    let (mut desk, id) = make_desktop(
        config,
        SCREEN,
        Rectangle::from_coords(180, 140, 460, 340),
        "plain",
    );
    let base = 20_000u64;
    let update = desk.sync_ornaments(base);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(desk.next_ornament_deadline(), Some(base + 500));
    let (mut now, _) = ensure_art(&mut desk, base, id, 100);
    assert!(!desk.ornaments.quads_for_window(id).is_empty());
    let revision = desk.ornament_visual_revision();

    // Move (wctl Move / Resize share wm.set_geometry).
    let moved = Rectangle::from_coords(120, 100, 400, 300);
    desk.wm.set_geometry(id, moved);
    now += 1;
    let update = desk.sync_ornaments(now);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(id).is_empty());
    assert_eq!(desk.ornament_visual_revision(), revision + 1);
    assert_eq!(desk.next_ornament_deadline(), Some(now + 500));
    assert_eq!(desk.geometry(id).unwrap().outer(), moved);

    // Resize.
    let (mut now2, _) = ensure_art(&mut desk, now, id, 100);
    let resized = Rectangle::from_coords(120, 100, 440, 340);
    desk.wm.set_geometry(id, resized);
    now2 += 1;
    let update = desk.sync_ornaments(now2);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(id).is_empty());
    assert_eq!(desk.next_ornament_deadline(), Some(now2 + 500));

    // Hide removes generator, cache, deadline, and pillar influence.
    let (mut now3, _) = ensure_art(&mut desk, now2, id, 100);
    desk.wm.hide_window(id);
    now3 += 1;
    let update = desk.sync_ornaments(now3);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(id).is_empty());
    assert_eq!(desk.next_ornament_deadline(), None);
    assert_eq!(desk.ornaments.resource_stats().windows, 0);
    let later = desk.sync_ornaments(now3 + 1_000_000);
    assert_eq!(later, OrnamentUpdate::default());
    assert_eq!(desk.next_ornament_deadline(), None);

    // Unhide starts a fresh dwell, not old art.
    desk.wm.unhide_window(id);
    let now4 = now3 + 1;
    let update = desk.sync_ornaments(now4);
    assert!(!update.visual_changed);
    assert_eq!(desk.ornaments.resource_stats().windows, 1);
    assert_eq!(desk.next_ornament_deadline(), Some(now4 + 500));
    assert!(desk.ornaments.quads_for_window(id).is_empty());
    let (now5, _) = ensure_art(&mut desk, now4, id, 100);

    let quads_art = desk.ornaments.quads_for_window(id).to_vec();
    let revision_art = desk.ornament_visual_revision();
    let deadline_art = desk.next_ornament_deadline();

    // Sticky preserves state across desk creation/focus.
    desk.wm.set_sticky(id, true);
    let update = desk.sync_ornaments(now5);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(desk.ornaments.quads_for_window(id), quads_art.as_slice());
    assert_eq!(desk.ornament_visual_revision(), revision_art);
    assert_eq!(desk.next_ornament_deadline(), deadline_art);

    desk.wm.execute_vdesk_script("new local desk2\nfocus 2\n").unwrap();
    let update = desk.sync_ornaments(now5);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(desk.ornaments.quads_for_window(id), quads_art.as_slice());
    assert_eq!(desk.ornament_visual_revision(), revision_art);
    assert_eq!(desk.next_ornament_deadline(), deadline_art);

    // Off-workspace (non-sticky on inactive slot) omits the window entirely.
    desk.wm.set_sticky(id, false);
    let update = desk.sync_ornaments(now5);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(id).is_empty());
    assert_eq!(desk.next_ornament_deadline(), None);
    assert_eq!(desk.ornaments.resource_stats().windows, 0);

    desk.wm.execute_vdesk_script("focus 1\n").unwrap();
    let now6 = now5 + 1;
    let update = desk.sync_ornaments(now6);
    assert!(!update.visual_changed);
    assert_eq!(desk.ornaments.resource_stats().windows, 1);
    assert_eq!(desk.next_ornament_deadline(), Some(now6 + 500));
    let (now7, _) = ensure_art(&mut desk, now6, id, 100);

    // Delete/close via desktop removal.
    desk.remove_window(id);
    let update = desk.sync_ornaments(now7 + 1);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(id).is_empty());
    assert_eq!(desk.next_ornament_deadline(), None);
    assert_eq!(desk.ornaments.resource_stats().windows, 0);
}

#[test]
fn focus_restack_delete_and_cancelled_geometry_preserve_or_reconcile_state() {
    let config = Ornaments {
        dwell_delay_ms: 500,
        growth_tick_ms: 100,
        ..ornaments_enabled(OrnamentTheme::Moss)
    };
    let (mut desk, w1) = make_desktop(
        config,
        SCREEN,
        Rectangle::from_coords(80, 80, 320, 260),
        "plain",
    );
    let w2 = desk.alloc_term_window(Some(Rectangle::from_coords(260, 180, 560, 400)));
    let base = 30_000u64;
    desk.sync_ornaments(base);
    let now = ensure_art_all(&mut desk, base, &[w1, w2], 100);
    assert!(!desk.ornaments.quads_for_window(w1).is_empty());
    assert!(!desk.ornaments.quads_for_window(w2).is_empty());
    let q1 = desk.ornaments.quads_for_window(w1).to_vec();
    let q2 = desk.ornaments.quads_for_window(w2).to_vec();
    let revision = desk.ornament_visual_revision();
    let deadline = desk.next_ornament_deadline();

    desk.wm.focus_and_raise(w1);
    let update = desk.sync_ornaments(now);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(desk.ornament_visual_revision(), revision);
    assert_eq!(desk.ornaments.quads_for_window(w1), q1.as_slice());
    assert_eq!(desk.ornaments.quads_for_window(w2), q2.as_slice());
    assert_eq!(desk.next_ornament_deadline(), deadline);

    desk.wm.lower(w1);
    let update = desk.sync_ornaments(now);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(desk.ornament_visual_revision(), revision);
    assert_eq!(desk.ornaments.quads_for_window(w1), q1.as_slice());
    assert_eq!(desk.ornaments.quads_for_window(w2), q2.as_slice());
    assert_eq!(desk.next_ornament_deadline(), deadline);

    // Interacting sheds only its owning window.
    desk.drag = DragMode::Moving { id: w1, offset: Point::new(4, 4), button: 1 };
    let update = desk.sync_ornaments(now);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(w1).is_empty());
    assert_eq!(desk.ornaments.quads_for_window(w2), q2.as_slice());
    let revision_shed = desk.ornament_visual_revision();
    assert_eq!(revision_shed, revision + 1);

    // SweepNew has no owning window, so w1 returns to Dormant without art.
    desk.drag = DragMode::SweepNew {
        start: Some(Point::new(1, 1)),
        current: Point::new(3, 3),
        button: 1,
    };
    let update = desk.sync_ornaments(now);
    assert_eq!(update, OrnamentUpdate::default());
    assert!(desk.ornaments.quads_for_window(w1).is_empty());
    assert_eq!(desk.ornament_visual_revision(), revision_shed);

    // Cancel with changed geometry starts a fresh dwell on the new outer.
    desk.drag = DragMode::Moving { id: w1, offset: Point::new(4, 4), button: 1 };
    let _ = desk.sync_ornaments(now);
    let moved = Rectangle::from_coords(100, 100, 360, 300);
    desk.wm.set_geometry(w1, moved);
    desk.cancel_pointer();
    let now_cancel = now + 1;
    let update = desk.sync_ornaments(now_cancel);
    assert!(!update.visual_changed);
    assert_eq!(desk.ornament_visual_revision(), revision_shed);
    assert!(desk.ornaments.quads_for_window(w1).is_empty());
    assert_eq!(desk.ornaments.resource_stats().windows, 2);
    assert_eq!(
        desk.next_ornament_deadline(),
        Some(deadline.unwrap().min(now_cancel + 500))
    );

    // Delete/close removes cached art and contribution.
    desk.remove_window(w2);
    let now_del = now_cancel + 1;
    let update = desk.sync_ornaments(now_del);
    assert!(update.visual_changed);
    assert!(desk.ornaments.quads_for_window(w2).is_empty());
    assert_eq!(desk.ornaments.resource_stats().windows, 1);
    assert_eq!(desk.next_ornament_deadline(), Some(now_cancel + 500));

    desk.wm.close_window(w1);
    let update = desk.sync_ornaments(now_del);
    assert!(!update.visual_changed);
    assert!(desk.ornaments.quads_for_window(w1).is_empty());
    assert_eq!(desk.ornaments.resource_stats().windows, 0);
    assert_eq!(desk.next_ornament_deadline(), None);
}

#[test]
fn ornaments_stay_exterior_add_no_hitboxes_and_leave_client_geometry_unchanged() {
    let config = Ornaments {
        dwell_delay_ms: 200,
        growth_tick_ms: 125,
        ..ornaments_enabled(OrnamentTheme::ByLabel)
    };
    let prepared = prepare_style(&resolved_with(config), &StdFontSource);
    let screen = Rectangle::from_coords(0, 0, 1024, 768);
    let (mut desk, w1) = WindowedDesktop::with_style(screen, prepared.style);
    let specs = [
        (w1, "plain", Rectangle::from_coords(80, 60, 340, 240)),
        (
            desk.alloc_term_window(Some(Rectangle::from_coords(420, 60, 680, 240))),
            "acme",
            Rectangle::from_coords(420, 60, 680, 240),
        ),
        (
            desk.alloc_term_window(Some(Rectangle::from_coords(80, 440, 340, 640))),
            "stats",
            Rectangle::from_coords(80, 440, 340, 640),
        ),
        (
            desk.alloc_term_window(Some(Rectangle::from_coords(420, 440, 680, 640))),
            "proof",
            Rectangle::from_coords(420, 440, 680, 640),
        ),
    ];
    let ids: Vec<WinId> = specs.iter().map(|&(id, _, _)| id).collect();
    for &(id, label, rect) in &specs {
        desk.wm.set_geometry(id, rect);
        desk.wm.window_mut(id).unwrap().label = label.into();
    }

    let geometry_before: Vec<(Rectangle, Rectangle, Rectangle)> = ids
        .iter()
        .map(|&id| {
            let g = desk.geometry(id).unwrap();
            (desk.wm.window(id).unwrap().rect, g.outer(), g.inner())
        })
        .collect();
    let publishes_before: Vec<Option<Rectangle>> = ids
        .iter()
        .map(|&id| desk.geometry(id).and_then(|g| g.publish()))
        .collect();
    let grid_points: Vec<Point> = (0..=768)
        .step_by(23)
        .flat_map(|y| (0..=1024).step_by(29).map(move |x| Point::new(x, y)))
        .collect();
    let hit_before: Vec<Option<WinId>> =
        grid_points.iter().map(|&p| desk.wm.hit_test(p)).collect();

    let base = 50_000u64;
    desk.sync_ornaments(base);
    let _now = ensure_art_all(&mut desk, base, &ids, 200);
    assert_eq!(hit_before, grid_points.iter().map(|&p| desk.wm.hit_test(p)).collect::<Vec<_>>());

    let expected_hit = |desk: &WindowedDesktop, pt: Point| -> Option<WinId> {
        desk.wm
            .visible_windows()
            .into_iter()
            .rev()
            .find(|&id| desk.geometry(id).is_some_and(|g| g.outer_contains(pt)))
    };
    for (index, &id) in ids.iter().enumerate() {
        let owner = desk.wm.window(id).unwrap().rect;
        assert_eq!(owner, geometry_before[index].0);
        let g = desk.geometry(id).unwrap();
        assert_eq!(g.outer(), geometry_before[index].1);
        assert_eq!(g.inner(), geometry_before[index].2);
        assert_eq!(g.publish(), publishes_before[index]);
        let quads = desk.ornaments.quads_for_window(id);
        assert_quads_exterior(quads, owner, screen);
        for q in quads {
            let pt = Point::new(q.rect.min.x, q.rect.min.y);
            assert!(!owner.contains(pt), "ornament point {pt:?} inside owner");
            assert_eq!(desk.wm.hit_test(pt), expected_hit(&desk, pt));
            assert_ne_owner(&desk, pt, id);
        }
    }
}

fn assert_ne_owner(desk: &WindowedDesktop, pt: Point, owner: WinId) {
    if desk
        .wm
        .visible_windows()
        .into_iter()
        .any(|id| id != owner && desk.geometry(id).is_some_and(|g| g.outer_contains(pt)))
    {
        return;
    }
    assert_ne!(desk.wm.hit_test(pt), Some(owner), "ornament point {pt:?} hits owner {owner}");
}

fn ref_over(dst: Px, src: Px) -> Px {
    if src.a == 0 {
        return dst;
    }
    if src.a == 255 || dst.a == 0 {
        return src;
    }
    let sa = src.a as u32;
    let da = dst.a as u32;
    if da == 255 {
        let mix = |s: u8, d: u8| ((s as u32 * sa + d as u32 * (255 - sa) + 127) / 255) as u8;
        return Px::rgba(mix(src.r, dst.r), mix(src.g, dst.g), mix(src.b, dst.b), 255);
    }
    let out_a = (sa * 255 + da * (255 - sa) + 127) / 255;
    let mix = |s: u8, d: u8| {
        ((s as u32 * sa * 255 + d as u32 * da * (255 - sa) + 127 * out_a) / (255 * out_a)) as u8
    };
    Px::rgba(mix(src.r, dst.r), mix(src.g, dst.g), mix(src.b, dst.b), out_a as u8)
}

#[test]
fn cpu_scene_renderer_paints_canonical_ornaments_after_shadow_and_before_border() {
    let ornaments = ornaments_enabled(OrnamentTheme::Moss);
    let base_resolved = ResolvedDesktop {
        shadow: Some(ShadowSpec {
            offset_x: 0,
            offset_y: 0,
            radius: 8,
            spread: 20,
            color: Rgba { r: 0, g: 0, b: 0, a: 90 },
        }),
        ..ResolvedDesktop::default()
    };
    let enabled_resolved = ResolvedDesktop { ornaments: ornaments.clone(), ..base_resolved.clone() };
    let rect = Rectangle::from_coords(180, 140, 460, 340);
    let prepared = prepare_style(&enabled_resolved, &StdFontSource);
    let (mut desk, id) = WindowedDesktop::with_style(SCREEN, prepared.style);
    desk.wm.set_geometry(id, rect);
    let base = 40_000u64;
    desk.sync_ornaments(base);
    let (now, _) = ensure_art(&mut desk, base, id, 100);
    let quads = desk.ornaments.quads_for_window(id).to_vec();
    assert_quads_exterior(&quads, rect, SCREEN);
    let shadow_rect = shadow_extent_rounded(
        rect,
        enabled_resolved.shadow.as_ref().unwrap(),
        desk.style.theme.window_corner_radius,
    )
    .unwrap();
    assert!(
        quads.iter().any(|q| q.rect.intersect(shadow_rect).is_some()),
        "ornament geometry must overlap the shadow to test shadow -> ornament order"
    );

    let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
    let mut frame = Image::new(1, 1);
    renderer.render(&mut frame, &desk);

    let disabled_resolved = ResolvedDesktop {
        ornaments: Ornaments::default(),
        ..base_resolved
    };
    let disabled_prepared = prepare_style(&disabled_resolved, &StdFontSource);
    let (mut control, control_id) =
        WindowedDesktop::with_style(SCREEN, disabled_prepared.style);
    control.wm.set_geometry(control_id, rect);
    let mut control_renderer =
        SceneRenderer::new(FsAssets, disabled_prepared.font, &control.style.theme);
    let mut control_frame = Image::new(1, 1);
    control_renderer.render(&mut control_frame, &control);

    let mut reference = control_frame.clone();
    let bounds = Rectangle::from_coords(0, 0, SCREEN.dx(), SCREEN.dy());
    for q in &quads {
        let Some(area) = q.rect.intersect(bounds) else { continue };
        let src = Px::rgba(q.color.r, q.color.g, q.color.b, q.color.a);
        if src.a == 0 {
            continue;
        }
        for y in area.min.y..area.max.y {
            for x in area.min.x..area.max.x {
                let index = (y * reference.width as i32 + x) as usize;
                reference.pixels[index] = ref_over(reference.pixels[index], src);
            }
        }
    }
    assert_eq!(
        frame.pixels, reference.pixels,
        "CPU frame must equal the shadow/desktop control plus ordered canonical ornament quads"
    );
    let _ = now;
}
