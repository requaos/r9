//! O3.3 host reload/activation tests: initial enabled configuration, neutral
//! pointer activation, disable/theme/dwell/cadence/sway/pillar/ledge changes,
//! label-driven reloads, resize, and public fallback/recovery invalidation.
//!
//! Host evidence only (in-memory surfaces, real retained manager); no physical
//! hardware claim is made. `Seat::sync` and the private Native loop `WinNotice`
//! handler are exercised through their public host-observable equivalents.

use r9_desktop_config::{
    OrnamentTheme, Ornaments, Palette, PillarFade, PillarLedges, Preset, ResolvedDesktop,
};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use rio::desktop::{
    DragMode, FullScenePresenter, GuiMode, PointerInput, SceneRenderer, SoftSurface, SurfaceOp,
    WindowedDesktop, apply_activation, apply_activation_at, prepare_style,
};
use rio::ornament::{
    OrnamentQuad, OrnamentResourceStats, OrnamentUpdate,
};
use rio::wallpaper::FsAssets;
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 1024, 768);
const FAR: Point = Point::new(1010, 12);

fn enabled(theme: OrnamentTheme, dwell: u32, tick: u32) -> Ornaments {
    Ornaments {
        enable: true,
        dwell_delay_ms: dwell,
        growth_tick_ms: tick,
        default_theme: theme,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway: false,
    }
}

fn with_orn(ornaments: Ornaments, base: ResolvedDesktop) -> ResolvedDesktop {
    ResolvedDesktop { ornaments, ..base }
}

struct ReloadRig {
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    surface: SoftSurface,
    presenter: FullScenePresenter,
    input: PointerInput,
    screen: Rectangle,
    now: u64,
}

impl ReloadRig {
    fn new(resolved: ResolvedDesktop) -> (Self, WinId) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        let (desk, startup) = WindowedDesktop::with_style(SCREEN, prepared.style);
        let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        let input = PointerInput::new(&desk.style.resolved.input);
        (
            Self {
                desk,
                renderer,
                surface: SoftSurface::new(SCREEN),
                presenter: FullScenePresenter::new(GuiMode::Composite),
                input,
                screen: SCREEN,
                now: 0,
            },
            startup,
        )
    }

    fn sync(&mut self, now: u64) -> OrnamentUpdate {
        self.now = now;
        let update = self.desk.sync_ornaments(now);
        if update.visual_changed
            && let Some(rect) = update.scheduling_bounds
        {
            self.presenter.invalidate(rect);
        }
        update
    }

    fn deadline(&self) -> Option<u64> {
        self.desk.next_ornament_deadline()
    }

    fn quads(&self, id: WinId) -> &[OrnamentQuad] {
        self.desk.ornaments.quads_for_window(id)
    }

    fn has_art(&self, id: WinId) -> bool {
        !self.desk.ornaments.quads_for_window(id).is_empty()
    }

    fn full(&self, at: Point) -> SoftSurface {
        let mut oracle = SoftSurface::new(self.screen);
        for (&id, term) in &self.desk.terms {
            if term.gui_active
                && let (Some(img), Some(publish)) = (
                    self.surface.gui_image(id),
                    self.desk.geometry(id).and_then(|g| g.publish()),
                )
            {
                oracle.set_gui(id, publish, img.clone());
            }
        }
        let prepared = prepare_style(&self.desk.style.resolved, &StdFontSource);
        let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &self.desk.style.theme);
        FullScenePresenter::new(GuiMode::Composite)
            .present(&mut oracle, &mut renderer, &self.desk, at)
            .expect("fresh oracle present");
        oracle
    }

    fn step(&mut self, what: &str, at: Point) -> Vec<SurfaceOp> {
        self.surface.log.clear();
        self.presenter
            .present(&mut self.surface, &mut self.renderer, &self.desk, at)
            .expect("incremental present");
        let ops = std::mem::take(&mut self.surface.log);
        let oracle = self.full(at);
        assert_eq!(
            oracle.screen.pixels, self.surface.screen.pixels,
            "{what}: screen pixels differ from fresh full render"
        );
        assert_eq!(
            oracle.retained.pixels, self.surface.retained.pixels,
            "{what}: retained pixels differ from fresh full render"
        );
        ops
    }

    fn activate_at(&mut self, resolved: ResolvedDesktop, now: u64, retry_assets: bool) -> Vec<String> {
        let prepared = prepare_style(&resolved, &StdFontSource);
        let notes = apply_activation_at(
            &mut self.desk,
            &mut self.renderer,
            &mut self.input,
            prepared,
            retry_assets,
            now,
        );
        self.now = now;
        notes
    }

    fn activate_legacy(&mut self, resolved: ResolvedDesktop, retry_assets: bool) -> Vec<String> {
        let prepared = prepare_style(&resolved, &StdFontSource);
        apply_activation(
            &mut self.desk,
            &mut self.renderer,
            &mut self.input,
            prepared,
            retry_assets,
        )
    }

    fn advance_until_art(&mut self, mut now: u64, id: WinId, max: usize) -> (u64, OrnamentUpdate) {
        let mut last = OrnamentUpdate::default();
        for step in 0..=max {
            if self.has_art(id) {
                return (now, last);
            }
            if step > 0 {
                let Some(deadline) = self.deadline() else { break };
                now = deadline.max(now);
            }
            last = self.sync(now);
            if self.has_art(id) {
                return (now, last);
            }
        }
        panic!("window {id} produced no ornament art within {max} steps");
    }

    fn grow_all(&mut self, mut now: u64, ids: &[WinId], max: usize) -> u64 {
        for _ in 0..max {
            if ids.iter().all(|&id| self.has_art(id)) {
                return now;
            }
            let Some(deadline) = self.deadline() else { break };
            now = deadline.max(now);
            self.sync(now);
        }
        panic!("windows {ids:?} did not produce ornament art within {max} steps");
    }

    fn grow_to_maturity(&mut self, mut now: u64, max: usize) -> u64 {
        for _ in 0..max {
            let Some(deadline) = self.deadline() else { return now };
            now = deadline.max(now);
            self.sync(now);
        }
        panic!("ornaments did not reach static maturity within {max} ticks");
    }

    fn resize_screen(&mut self, screen: Rectangle, now: u64) -> OrnamentUpdate {
        self.desk.resize_screen(screen);
        self.screen = screen;
        self.surface = SoftSurface::new(screen);
        self.presenter.invalidate_all();
        self.sync(now)
    }
}

fn assert_full_base_and_show(log: &[SurfaceOp], screen: Rectangle, what: &str) {
    let base_uploads = log
        .iter()
        .filter(|op| matches!(op, SurfaceOp::Upload { blend: false, .. }))
        .count();
    assert_eq!(base_uploads, 1, "{what}: one complete base upload; ops {log:?}");
    let shows: Vec<&SurfaceOp> =
        log.iter().filter(|op| matches!(op, SurfaceOp::Show(_))).collect();
    assert_eq!(shows.len(), 1, "{what}: one complete show; ops {log:?}");
    assert_eq!(shows[0], &SurfaceOp::Show(screen), "{what}: full show");
    assert!(
        log.iter().all(|op| !matches!(
            op,
            SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) if *rect != screen
        )),
        "{what}: partial upload/show op in {log:?}"
    );
}

#[test]
fn initial_enabled_config_is_applied_before_first_frame() {
    let orn = enabled(OrnamentTheme::Moss, 250, 125);
    let (mut rig, id) = ReloadRig::new(with_orn(orn.clone(), ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 680, 500));
    rig.desk.apply_shell_output(id, "term% init\n");
    assert_eq!(rig.desk.ornaments.config(), &orn);
    assert_eq!(rig.desk.ornaments.config(), &rig.desk.style.resolved.ornaments);
    assert_eq!(rig.deadline(), None, "no retained entries before first reconcile");

    let base = 20_000u64;
    let update = rig.sync(base);
    assert!(!update.visual_changed);
    assert_eq!(rig.deadline(), Some(base + 250));
    assert!(rig.quads(id).is_empty());
    let ops = rig.step("first frame before dwell", FAR);
    assert_full_base_and_show(&ops, SCREEN, "first frame");

    let (now, _) = rig.advance_until_art(base, id, 400);
    assert!(!rig.quads(id).is_empty());
    let ops = rig.step("first art frame", FAR);
    assert_full_base_and_show(&ops, SCREEN, "first art frame");
    let _ = now;
}

#[test]
fn neutral_pointer_activation_enables_and_preserves_ornament_progress() {
    let (mut rig, id) = ReloadRig::new(ResolvedDesktop::default());
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 680, 500));
    rig.desk.apply_shell_output(id, "term% activate\n");
    rig.step("classic initial", FAR);

    let base = 40_000u64;
    let enabled_orn = enabled(OrnamentTheme::Moss, 200, 125);
    let enabled_res = with_orn(enabled_orn.clone(), ResolvedDesktop::default());
    let notes = rig.activate_at(enabled_res, base, false);
    assert!(notes.is_empty());
    assert_eq!(rig.desk.ornaments.config(), &enabled_orn);
    let update = rig.sync(base);
    assert!(!update.visual_changed);
    assert_eq!(rig.deadline(), Some(base + 200));
    let ops = rig.step("activation frame", FAR);
    assert_full_base_and_show(&ops, SCREEN, "activation frame");

    let (now, _) = rig.advance_until_art(base, id, 400);
    let quads = rig.quads(id).to_vec();
    let rev = rig.desk.ornament_visual_revision();
    let deadline = rig.deadline();

    let dark_res = with_orn(
        enabled_orn.clone(),
        ResolvedDesktop { palette: Palette::preset(Preset::Dark), ..ResolvedDesktop::default() },
    );
    let notes = rig.activate_at(dark_res, now + 1, false);
    assert!(notes.is_empty());
    assert_eq!(rig.desk.ornaments.config(), &enabled_orn);
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
    assert_eq!(rig.quads(id), quads.as_slice());
    assert_eq!(rig.deadline(), deadline);
    let update = rig.sync(now + 1);
    assert!(!update.visual_changed);
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
    assert_eq!(rig.quads(id), quads.as_slice());
    assert_eq!(rig.deadline(), deadline);
    let ops = rig.step("palette activation", FAR);
    assert_full_base_and_show(&ops, SCREEN, "palette activation frame");

    let light_res = with_orn(
        enabled_orn.clone(),
        ResolvedDesktop { palette: Palette::preset(Preset::Light), ..ResolvedDesktop::default() },
    );
    let notes = rig.activate_legacy(light_res, false);
    assert!(notes.is_empty());
    let update = rig.sync(now + 1);
    assert!(!update.visual_changed);
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
    assert_eq!(rig.quads(id), quads.as_slice());
    assert_eq!(rig.deadline(), deadline);
    let ops = rig.step("legacy activation", FAR);
    assert_full_base_and_show(&ops, SCREEN, "legacy activation frame");
}

#[test]
fn disable_activation_clears_quads_and_schedules_complete_frame() {
    let orn = enabled(OrnamentTheme::Moss, 200, 125);
    let (mut rig, id) = ReloadRig::new(with_orn(orn.clone(), ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(200, 160, 620, 460));
    rig.desk.apply_shell_output(id, "term% disable\n");
    let base = 50_000u64;
    rig.sync(base);
    let (now, _) = rig.advance_until_art(base, id, 400);
    assert!(!rig.quads(id).is_empty());
    rig.step("art", FAR);
    let rev_art = rig.desk.ornament_visual_revision();

    let disabled_orn = Ornaments { enable: false, ..orn.clone() };
    let disabled_res = with_orn(disabled_orn.clone(), ResolvedDesktop::default());
    let t = now + 1;
    rig.activate_at(disabled_res, t, false);
    assert_eq!(rig.desk.ornaments.config(), &disabled_orn);
    assert!(rig.quads(id).is_empty());
    assert_eq!(rig.deadline(), None);
    assert_eq!(rig.desk.ornaments.resource_stats(), OrnamentResourceStats::default());
    let rev_disabled = rig.desk.ornament_visual_revision();
    assert!(rev_disabled > rev_art);
    let update = rig.sync(t);
    assert!(!update.visual_changed);
    let ops = rig.step("disabled complete frame", FAR);
    assert_full_base_and_show(&ops, SCREEN, "disable complete frame");
    let ops = rig.step("disabled idle", FAR);
    assert!(ops.is_empty(), "idle after disable must emit no ops: {ops:?}");

    let re_orn = Ornaments { enable: true, ..disabled_orn };
    let re_res = with_orn(re_orn.clone(), ResolvedDesktop::default());
    let t2 = t + 10;
    rig.activate_at(re_res, t2, false);
    let update = rig.sync(t2);
    assert!(!update.visual_changed);
    assert_eq!(rig.deadline(), Some(t2 + 200));
    assert!(rig.quads(id).is_empty());
    let ops = rig.step("re-enabled before dwell", FAR);
    assert_full_base_and_show(&ops, SCREEN, "re-enable frame");
    let (now2, _) = rig.advance_until_art(t2, id, 400);
    assert!(!rig.quads(id).is_empty());
    let ops = rig.step("re-enabled art", FAR);
    assert_full_base_and_show(&ops, SCREEN, "re-enabled art frame");
    let _ = now2;
}

#[test]
fn default_theme_change_rebuilds_after_new_dwell_and_preserves_unrelated_style_activation() {
    let orn = enabled(OrnamentTheme::Moss, 250, 125);
    let (mut rig, a) = ReloadRig::new(with_orn(orn.clone(), ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(a, Rectangle::from_coords(120, 100, 460, 320));
    let b = rig.desk.alloc_term_window(Some(Rectangle::from_coords(540, 360, 880, 620)));
    let base = 60_000u64;
    rig.sync(base);
    let mut now = rig.grow_all(base, &[a, b], 400);
    rig.step("art both", FAR);
    let qa = rig.quads(a).to_vec();
    let qb = rig.quads(b).to_vec();
    let rev = rig.desk.ornament_visual_revision();
    let deadline = rig.deadline();

    let palette_res = with_orn(
        orn.clone(),
        ResolvedDesktop { palette: Palette::preset(Preset::Dark), ..ResolvedDesktop::default() },
    );
    rig.activate_at(palette_res, now, false);
    rig.sync(now);
    assert_eq!(rig.quads(a), qa.as_slice());
    assert_eq!(rig.quads(b), qb.as_slice());
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
    assert_eq!(rig.deadline(), deadline);

    let serif_orn = Ornaments { default_theme: OrnamentTheme::Serifs, ..orn.clone() };
    let serif_res = with_orn(
        serif_orn.clone(),
        ResolvedDesktop { palette: Palette::preset(Preset::Dark), ..ResolvedDesktop::default() },
    );
    let t = now + 1;
    rig.activate_at(serif_res, t, false);
    assert_eq!(rig.desk.ornaments.config(), &serif_orn);
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
    let update = rig.sync(t);
    assert!(update.visual_changed);
    assert!(rig.quads(a).is_empty());
    assert!(rig.quads(b).is_empty());
    assert_eq!(rig.desk.ornament_visual_revision(), rev + 1);
    assert_eq!(rig.deadline(), Some(t + 250));
    let ops = rig.step("theme reset frame", FAR);
    assert_full_base_and_show(&ops, SCREEN, "theme reset frame");

    let update = rig.sync(t + 249);
    assert!(!update.visual_changed);
    let ops = rig.step("before new dwell", FAR);
    assert!(ops.is_empty(), "idle before new dwell: {ops:?}");

    let (now2, _) = rig.advance_until_art(t, a, 400);
    assert!(!rig.quads(a).is_empty());
    assert!(!rig.quads(b).is_empty());
    let ops = rig.step("new theme art frame", FAR);
    assert_full_base_and_show(&ops, SCREEN, "new theme art frame");
    now = now2;
    let _ = now;
}

#[test]
fn by_label_label_change_requires_reconcile_and_starts_new_dwell() {
    let orn = enabled(OrnamentTheme::ByLabel, 250, 125);
    let (mut rig, id) = ReloadRig::new(with_orn(orn, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(200, 160, 620, 460));
    rig.desk.wm.window_mut(id).unwrap().label = "plain".into();
    rig.desk.apply_shell_output(id, "term% label\n");
    let base = 70_000u64;
    rig.sync(base);
    let (now, _) = rig.advance_until_art(base, id, 400);
    rig.step("plain art", FAR);
    let quads = rig.quads(id).to_vec();
    let rev = rig.desk.ornament_visual_revision();
    let deadline = rig.deadline();

    // Host equivalent of /dev/wsys label mutation: the mutation alone changes
    // nothing until reconcile; Native's private WinNotice::Label returns
    // changed=true so the loop marks dirty and requests the reconcile frame.
    rig.desk.wm.window_mut(id).unwrap().label = "garden".into();
    assert_eq!(rig.quads(id), quads.as_slice());
    assert_eq!(rig.deadline(), deadline);
    let update = rig.sync(now);
    assert!(!update.visual_changed);
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
    assert_eq!(rig.quads(id), quads.as_slice());
    assert_eq!(rig.deadline(), deadline);

    let t = now + 1;
    rig.desk.wm.window_mut(id).unwrap().label = "acme".into();
    let update = rig.sync(t);
    assert!(update.visual_changed);
    assert!(rig.quads(id).is_empty());
    assert_eq!(rig.desk.ornament_visual_revision(), rev + 1);
    assert_eq!(rig.deadline(), Some(t + 250));
    let ops = rig.step("label theme change", FAR);
    assert_full_base_and_show(&ops, SCREEN, "label theme frame");
    let (now2, _) = rig.advance_until_art(t, id, 400);
    assert!(!rig.quads(id).is_empty());
    let _ = now2;
}

#[test]
fn pillar_ledge_and_fade_changes_rebuild_with_activation_timestamp() {
    let pillars = enabled(OrnamentTheme::Pillars, 0, 2000);
    let (mut rig, lower) = ReloadRig::new(with_orn(pillars.clone(), ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(lower, Rectangle::from_coords(300, 480, 640, 660));
    let upper = rig
        .desk
        .alloc_term_window(Some(Rectangle::from_coords(300, 160, 640, 340)));
    let base = 100_000u64;
    rig.sync(base);
    let now = rig.grow_all(base, &[lower, upper], 400);
    rig.step("pillars art", FAR);
    let rev_before = rig.desk.ornament_visual_revision();

    let t = now + 500;
    let fade_orn = Ornaments { pillar_fade: PillarFade::SmoothAlpha, ..pillars.clone() };
    rig.activate_at(with_orn(fade_orn.clone(), ResolvedDesktop::default()), t, false);
    assert_eq!(rig.desk.ornaments.config(), &fade_orn);
    assert_eq!(
        rig.deadline(),
        Some(t + 2000),
        "pillar fade rebuild must be timestamped activation time, never last_tick_ms=0"
    );
    let update = rig.sync(t);
    assert!(!update.visual_changed, "no bogus elapsed step after fade rebuild");
    assert_eq!(rig.deadline(), Some(t + 2000));
    assert!(!rig.quads(upper).is_empty());
    assert!(!rig.quads(lower).is_empty());
    let ops = rig.step("fade activation", FAR);
    assert_full_base_and_show(&ops, SCREEN, "fade activation frame");

    let t2 = t + 100;
    let ledge_orn = Ornaments { pillar_ledges: PillarLedges::ScreenBottom, ..fade_orn.clone() };
    let before_upper = rig.quads(upper).to_vec();
    let before_lower = rig.quads(lower).to_vec();
    let rev_before_ledge = rig.desk.ornament_visual_revision();
    rig.activate_at(with_orn(ledge_orn.clone(), ResolvedDesktop::default()), t2, false);
    assert_eq!(rig.desk.ornaments.config(), &ledge_orn);
    assert_eq!(
        rig.deadline(),
        Some(t2 + 2000),
        "pillar ledge rebuild must be timestamped activation time"
    );
    assert!(
        rig.desk.ornament_visual_revision() > rev_before_ledge,
        "pillar ledge rebuild must update cached quads"
    );
    assert!(
        rig.quads(upper) != before_upper.as_slice()
            || rig.quads(lower) != before_lower.as_slice()
    );
    let update = rig.sync(t2);
    assert!(!update.visual_changed);
    assert_eq!(rig.deadline(), Some(t2 + 2000));
    let ops = rig.step("ledge activation", FAR);
    assert_full_base_and_show(&ops, SCREEN, "ledge activation frame");

    let t3 = t2 + 100;
    let larger = Rectangle::from_coords(0, 0, 1024, 900);
    let old_outer = rig.desk.geometry(upper).unwrap().outer();
    let rev_before_resize = rig.desk.ornament_visual_revision();
    let update = rig.resize_screen(larger, t3);
    assert_eq!(rig.desk.geometry(upper).unwrap().outer(), old_outer);
    assert!(update.visual_changed, "screen-bottom pillar target changes on resize");
    assert!(rig.desk.ornament_visual_revision() > rev_before_resize);
    for id in [lower, upper] {
        for q in rig.quads(id) {
            assert!(larger.contains_rect(q.rect), "quad {:?} outside resized screen", q.rect);
        }
    }
    let ops = rig.step("resized pillar screen", FAR);
    assert_full_base_and_show(&ops, larger, "resized pillar frame");
    let _ = rev_before;
}

#[test]
fn dwell_and_growth_tick_activation_preserves_progress_and_resets_sample_time() {
    let cfg = enabled(OrnamentTheme::Moss, 1000, 1000);
    let (mut rig, id) = ReloadRig::new(with_orn(cfg.clone(), ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 680, 500));
    rig.desk.apply_shell_output(id, "term% timing\n");
    let base = 170_000u64;
    rig.sync(base);
    assert_eq!(rig.deadline(), Some(base + 1000));
    rig.sync(base + 1000);
    assert!(!rig.quads(id).is_empty());
    assert_eq!(rig.deadline(), Some(base + 2000));
    rig.sync(base + 2000);
    let quads_progress = rig.quads(id).to_vec();
    let rev_progress = rig.desk.ornament_visual_revision();
    assert_eq!(rig.deadline(), Some(base + 3000));

    let faster = Ornaments { growth_tick_ms: 250, ..cfg.clone() };
    let t = base + 2500;
    rig.activate_at(with_orn(faster.clone(), ResolvedDesktop::default()), t, false);
    assert_eq!(rig.quads(id), quads_progress.as_slice());
    assert_eq!(rig.desk.ornament_visual_revision(), rev_progress);
    assert_eq!(rig.deadline(), Some(t + 250));
    let update = rig.sync(t);
    assert!(!update.visual_changed, "activation must not inject bogus elapsed time");
    assert_eq!(rig.desk.ornament_visual_revision(), rev_progress);
    assert_eq!(rig.quads(id), quads_progress.as_slice());
    assert_eq!(rig.deadline(), Some(t + 250));
    let ops = rig.step("cadence activation", FAR);
    assert_full_base_and_show(&ops, SCREEN, "cadence activation frame");

    rig.sync(t + 250);
    let deadline_next = rig.deadline();
    assert!(
        deadline_next.is_none() || deadline_next == Some(t + 500),
        "next growth deadline must be relative to reset sample timestamp, got {deadline_next:?}"
    );

    // Dwell change while Dormant preserves settled_at (not activation time).
    let (mut dormant_rig, did) =
        ReloadRig::new(with_orn(cfg.clone(), ResolvedDesktop::default()));
    dormant_rig.desk.wm.set_geometry(did, Rectangle::from_coords(220, 180, 680, 500));
    let dbase = 180_000u64;
    dormant_rig.sync(dbase);
    dormant_rig.desk.drag = DragMode::Moving { id: did, offset: Point::new(1, 1), button: 1 };
    dormant_rig.sync(dbase + 1);
    dormant_rig.desk.drag = DragMode::None;
    let release = dbase + 10;
    dormant_rig.sync(release);
    assert_eq!(dormant_rig.deadline(), Some(release + 1000));
    let longer = Ornaments { dwell_delay_ms: 2000, ..cfg.clone() };
    let act = release + 100;
    dormant_rig.activate_at(with_orn(longer.clone(), ResolvedDesktop::default()), act, false);
    assert_eq!(
        dormant_rig.deadline(),
        Some(release + 2000),
        "dormant settled_at timestamp preserved across dwell change"
    );
    let update = dormant_rig.sync(act);
    assert!(!update.visual_changed);
    assert_eq!(dormant_rig.deadline(), Some(release + 2000));
}

#[test]
fn vine_sway_activation_refreshes_quads_and_deadlines_only_on_pixel_change() {
    let cfg = enabled(OrnamentTheme::Moss, 100, 125);
    let (mut rig, id) = ReloadRig::new(with_orn(cfg.clone(), ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 680, 500));
    rig.desk.apply_shell_output(id, "term% sway\n");
    let base = 190_000u64;
    rig.sync(base);
    let matured = rig.grow_to_maturity(base, 4000);
    assert_eq!(rig.deadline(), None);
    let quads = rig.quads(id).to_vec();
    let rev = rig.desk.ornament_visual_revision();
    assert!(!quads.is_empty());
    rig.step("mature static", FAR);

    let sway_cfg = Ornaments { vine_sway: true, ..cfg.clone() };
    rig.activate_at(with_orn(sway_cfg.clone(), ResolvedDesktop::default()), matured, false);
    let deadline = rig.deadline().expect("mature eligible moss sway deadline");
    assert_eq!(deadline, matured + 125);
    let rev_sway = rig.desk.ornament_visual_revision();
    let quads_sway = rig.quads(id).to_vec();
    assert!(!quads_sway.is_empty());
    assert_eq!(
        rev_sway > rev,
        quads_sway != quads,
        "sway activation revision changes iff visible quads changed"
    );
    assert_eq!(rig.desk.ornaments.resource_stats().windows, 1);
    let ops = rig.step("sway activation", FAR);
    assert_full_base_and_show(&ops, SCREEN, "sway activation frame");

    let mut now = matured;
    let mut changed_ticks = 0usize;
    let mut quiet_ticks = 0usize;
    for _ in 0..32 {
        let Some(d) = rig.deadline() else { break };
        now = d;
        let before_rev = rig.desk.ornament_visual_revision();
        let update = rig.sync(now);
        let after_rev = rig.desk.ornament_visual_revision();
        assert_eq!(update.visual_changed, after_rev > before_rev);
        if update.visual_changed {
            changed_ticks += 1;
        } else {
            quiet_ticks += 1;
        }
        assert!(rig.deadline().is_some(), "eligible moss sway keeps periodic deadline");
    }
    assert!(changed_ticks > 0);
    let _ = quiet_ticks;

    let final_now = rig.deadline().map_or(now, |d| d.max(now));
    let quiet_cfg = Ornaments { vine_sway: false, ..cfg.clone() };
    let t_off = rig.deadline().map_or(final_now + 1, |d| d.saturating_sub(1).max(now));
    rig.activate_at(with_orn(quiet_cfg, ResolvedDesktop::default()), t_off, false);
    assert_eq!(rig.deadline(), None);
    assert!(!rig.quads(id).is_empty());
    let rev_off = rig.desk.ornament_visual_revision();
    let update = rig.sync(t_off + 100_000);
    assert!(!update.visual_changed);
    assert_eq!(rig.desk.ornament_visual_revision(), rev_off);
    let ops = rig.step("sway disabled", FAR);
    assert_full_base_and_show(&ops, SCREEN, "sway disabled frame");
}

#[test]
fn resize_reconcile_updates_screen_clips_and_forces_complete_repaint() {
    let cfg = enabled(OrnamentTheme::Moss, 200, 125);
    let (mut rig, id) = ReloadRig::new(with_orn(cfg, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(200, 160, 620, 460));
    rig.desk.apply_shell_output(id, "term% resize\n");
    let base = 200_000u64;
    rig.sync(base);
    let (now, _) = rig.advance_until_art(base, id, 400);
    let ops = rig.step("art", FAR);
    assert_full_base_and_show(&ops, SCREEN, "initial art frame");

    let larger = Rectangle::from_coords(0, 0, 1200, 900);
    let old_outer = rig.desk.geometry(id).unwrap().outer();
    rig.resize_screen(larger, now + 1);
    assert_eq!(rig.desk.geometry(id).unwrap().outer(), old_outer);
    for q in rig.quads(id) {
        assert!(larger.contains_rect(q.rect), "quad {:?} outside resized screen", q.rect);
    }
    let ops = rig.step("resized larger", FAR);
    assert_full_base_and_show(&ops, larger, "resize complete frame");

    rig.presenter.invalidate_all();
    let ops = rig.step("invalidate_all fallback path", FAR);
    assert_full_base_and_show(&ops, larger, "invalidate_all complete frame");
    rig.presenter.invalidate(Rectangle::from_coords(5, 5, 25, 25));
    let ops = rig.step("invalidate hint path", FAR);
    assert_full_base_and_show(&ops, larger, "invalidate hint complete frame");
    assert!(ops.iter().all(|op| !matches!(
        op,
        SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) if *rect != larger
    )));

    let smaller = Rectangle::from_coords(0, 0, 500, 400);
    let update = rig.resize_screen(smaller, now + 2);
    assert!(update.visual_changed);
    assert!(rig.quads(id).is_empty());
    assert_eq!(rig.deadline(), Some(now + 2 + 200));
    let ops = rig.step("shrunk", FAR);
    assert_full_base_and_show(&ops, smaller, "shrink complete frame");
}
