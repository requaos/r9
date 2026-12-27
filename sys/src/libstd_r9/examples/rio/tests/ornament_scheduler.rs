//! O3.2 host scheduler/manager/deadline contracts: dwell/deadline gating,
//! one complete frame per changed tick, no-op/late-tick suppression, mature
//! zero-deadline behavior, sway policy, disabled/hidden/swept states, and
//! depth-one frame scheduler coalescing in a native-style sync loop.
//!
//! Host evidence only (in-memory surfaces, real retained manager); no physical
//! hardware claim is made.

use r9_desktop_config::{
    OrnamentTheme, Ornaments, PillarFade, PillarLedges, ResolvedDesktop,
};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_gpui::FrameScheduler;
use rio::desktop::{
    DragMode, FullScenePresenter, GuiMode, SceneRenderer, SoftSurface, SurfaceOp,
    WindowedDesktop, prepare_style,
};
use rio::frame_phases::PhaseCounts;
use rio::ornament::{
    OrnamentQuad, OrnamentUpdate, OrnamentWindowSnapshot, RioOrnamentManager,
};
use rio::wallpaper::FsAssets;
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 1024, 768);
const FAR: Point = Point::new(1010, 12);

fn cfg(theme: OrnamentTheme, dwell: u32, tick: u32) -> Ornaments {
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

fn manager_cfg(theme: OrnamentTheme, tick: u32, sway: bool) -> Ornaments {
    Ornaments {
        enable: true,
        dwell_delay_ms: 0,
        growth_tick_ms: tick,
        default_theme: theme,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway: sway,
    }
}

fn with_orn(ornaments: Ornaments, base: ResolvedDesktop) -> ResolvedDesktop {
    ResolvedDesktop { ornaments, ..base }
}

struct LoopStep {
    update: OrnamentUpdate,
    requested: bool,
    presented: bool,
    ops: Vec<SurfaceOp>,
    phases_before: PhaseCounts,
    phases_after: PhaseCounts,
}

struct SchedulerRig {
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    surface: SoftSurface,
    presenter: FullScenePresenter,
    scheduler: FrameScheduler,
    now: u64,
    pending_dirty: bool,
}

impl SchedulerRig {
    fn new(resolved: ResolvedDesktop) -> (Self, WinId) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        let (desk, startup) = WindowedDesktop::with_style(SCREEN, prepared.style);
        let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        (
            Self {
                desk,
                renderer,
                surface: SoftSurface::new(SCREEN),
                presenter: FullScenePresenter::new(GuiMode::Composite),
                scheduler: FrameScheduler::new(),
                now: 0,
                pending_dirty: false,
            },
            startup,
        )
    }

    fn mark_dirty(&mut self) {
        self.pending_dirty = true;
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

    /// Native-style loop iteration: sync ornaments, fold scheduling bounds as
    /// hints, request one frame through the depth-one scheduler when dirty,
    /// and present only when a request was scheduled.
    fn loop_step(&mut self, now: u64) -> LoopStep {
        self.now = now;
        let update = self.desk.sync_ornaments(now);
        if update.visual_changed {
            if let Some(rect) = update.scheduling_bounds {
                self.presenter.invalidate(rect);
            }
            self.pending_dirty = true;
        }
        let requested = self.pending_dirty;
        if requested {
            self.scheduler.request();
            self.pending_dirty = false;
        }
        let phases_before = self.presenter.phase_counts();
        self.surface.log.clear();
        let before = self.presenter.perf(&self.renderer);
        let mut presented = false;
        if self.scheduler.begin_frame().is_some() {
            self.presenter
                .present(&mut self.surface, &mut self.renderer, &self.desk, FAR)
                .expect("present scheduled frame");
            let after = self.presenter.perf(&self.renderer);
            presented = after.frames != before.frames || after.cursor_moves != before.cursor_moves;
            self.scheduler.complete(presented);
        }
        let phases_after = self.presenter.phase_counts();
        let ops = std::mem::take(&mut self.surface.log);
        LoopStep { update, requested, presented, ops, phases_before, phases_after }
    }
}

fn assert_full_frame_ops(ops: &[SurfaceOp], screen: Rectangle, what: &str) {
    let uploads: Vec<&SurfaceOp> =
        ops.iter().filter(|op| matches!(op, SurfaceOp::Upload { .. })).collect();
    assert_eq!(uploads.len(), 1, "{what}: exactly one complete upload; ops {ops:?}");
    match uploads[0] {
        SurfaceOp::Upload { rect, blend } => {
            assert_eq!(*rect, screen, "{what}: upload rect must be screen");
            assert!(!blend, "{what}: base upload must not be a blended overlay");
        }
        _ => unreachable!(),
    }
    let shows: Vec<&SurfaceOp> =
        ops.iter().filter(|op| matches!(op, SurfaceOp::Show(_))).collect();
    assert_eq!(shows.len(), 1, "{what}: exactly one full show; ops {ops:?}");
    assert_eq!(shows[0], &SurfaceOp::Show(screen), "{what}: show rect must be screen");
    assert!(
        ops.iter().all(|op| !matches!(
            op,
            SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) if *rect != screen
        )),
        "{what}: partial upload/show op present in {ops:?}"
    );
}

fn assert_one_full_frame(step: &LoopStep, screen: Rectangle, what: &str) {
    assert!(step.update.visual_changed, "{what}: frame must follow a visual change");
    assert!(step.requested, "{what}: visual change must request a frame");
    assert!(step.presented, "{what}: requested frame must present");
    assert_full_frame_ops(&step.ops, screen, what);
    assert_eq!(
        step.phases_after.layout_phases,
        step.phases_before.layout_phases + 1,
        "{what}: one Layout phase"
    );
    assert_eq!(
        step.phases_after.prepaint_phases,
        step.phases_before.prepaint_phases + 1,
        "{what}: one Prepaint phase"
    );
    assert_eq!(
        step.phases_after.paint_phases,
        step.phases_before.paint_phases + 1,
        "{what}: one Paint phase"
    );
}

fn assert_idle_step(step: &LoopStep, what: &str) {
    assert!(!step.update.visual_changed, "{what}: idle step had visual change");
    assert!(!step.requested, "{what}: idle step requested a frame");
    assert!(!step.presented, "{what}: idle step presented");
    assert!(step.ops.is_empty(), "{what}: idle step emitted surface ops {:?}", step.ops);
    assert_eq!(
        step.phases_after, step.phases_before,
        "{what}: idle step ran Layout/Prepaint/Paint phases"
    );
}

fn wait_deadline(desk: &WindowedDesktop, others: &[Option<u64>]) -> Option<u64> {
    others
        .iter()
        .copied()
        .chain(std::iter::once(desk.next_ornament_deadline()))
        .flatten()
        .min()
}

#[test]
fn no_deadline_or_frame_before_dwell_and_earliest_deadline_multiplexing() {
    let (disabled_rig, _) = SchedulerRig::new(ResolvedDesktop::default());
    assert_eq!(disabled_rig.deadline(), None);

    let orn = cfg(OrnamentTheme::Moss, 1000, 125);
    let (mut rig, id) = SchedulerRig::new(with_orn(orn, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 700, 520));
    rig.desk.apply_shell_output(id, "term% wait\n");
    assert_eq!(rig.deadline(), None, "no entries before first reconcile");

    let base = 10_000u64;
    let step = rig.loop_step(base);
    assert_eq!(step.update, OrnamentUpdate::default());
    assert_idle_step(&step, "initial reconcile before dwell");
    assert_eq!(rig.deadline(), Some(base + 1000));
    assert_eq!(rig.scheduler.stats().idle, 1);

    // Earliest deadline multiplexing keeps other sources and picks the minimum.
    assert_eq!(wait_deadline(&rig.desk, &[None, None]), Some(base + 1000));
    assert_eq!(wait_deadline(&rig.desk, &[Some(base + 500), None]), Some(base + 500));
    assert_eq!(
        wait_deadline(&rig.desk, &[Some(base + 2000), Some(base + 5000)]),
        Some(base + 1000)
    );
    assert_eq!(
        wait_deadline(&disabled_rig.desk, &[Some(base + 7), None]),
        Some(base + 7)
    );

    let step = rig.loop_step(base + 999);
    assert_idle_step(&step, "one millisecond before dwell");
    assert_eq!(rig.deadline(), Some(base + 1000));

    let step = rig.loop_step(base + 1000);
    assert_eq!(
        rig.deadline(),
        Some(base + 1125),
        "dwell expiry schedules first growth deadline without injecting a growth tick"
    );
    if step.update.visual_changed {
        assert_one_full_frame(&step, SCREEN, "dwell expiry frame");
    } else {
        assert_idle_step(&step, "dwell expiry without immediate visuals");
    }

    // Repeated sync at the same timestamp must not double-advance or frame.
    let step = rig.loop_step(base + 1000);
    assert_idle_step(&step, "same timestamp dwell tick");
    assert_eq!(rig.deadline(), Some(base + 1125));
    let step = rig.loop_step(base + 1124);
    assert_idle_step(&step, "before first growth tick");
    assert_eq!(rig.deadline(), Some(base + 1125));
}

#[test]
fn changed_growth_tick_requests_one_complete_frame_and_same_tick_is_idle() {
    let orn = cfg(OrnamentTheme::Moss, 250, 125);
    let (mut rig, id) = SchedulerRig::new(with_orn(orn, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 700, 520));
    let base = 20_000u64;
    let step = rig.loop_step(base);
    assert_idle_step(&step, "base reconcile");

    let step = rig.loop_step(base + 250);
    if step.update.visual_changed {
        assert_one_full_frame(&step, SCREEN, "dwell expiry frame");
    } else {
        assert_idle_step(&step, "dwell expiry without visible change");
    }

    let mut now = base + 250;
    let mut saw_changed_growth = false;
    for _ in 0..2000 {
        let Some(deadline) = rig.deadline() else { break };
        now = deadline;
        let before_rev = rig.desk.ornament_visual_revision();
        let step = rig.loop_step(now);
        let after_rev = rig.desk.ornament_visual_revision();
        assert_eq!(step.update.visual_changed, after_rev > before_rev);
        if step.update.visual_changed {
            assert_one_full_frame(&step, SCREEN, "changed growth tick frame");
            saw_changed_growth = true;
            break;
        }
        assert_idle_step(&step, "unchanged growth timeout");
    }
    assert!(saw_changed_growth, "growth must produce a changed scheduled tick");

    let rev = rig.desk.ornament_visual_revision();
    let deadline = rig.deadline();
    let step = rig.loop_step(now);
    assert_idle_step(&step, "repeated tick at same timestamp");
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
    assert_eq!(rig.deadline(), deadline);
}

#[test]
fn dwell_expiry_deadline_and_late_tick_catchup_are_bounded() {
    let orn = cfg(OrnamentTheme::Moss, 250, 125);
    let (mut rig, id) = SchedulerRig::new(with_orn(orn, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 700, 520));
    let base = 30_000u64;
    let step = rig.loop_step(base);
    assert_idle_step(&step, "base");
    assert_eq!(rig.deadline(), Some(base + 250));

    let step = rig.loop_step(base + 250);
    if step.update.visual_changed {
        assert_one_full_frame(&step, SCREEN, "dwell expiry");
    } else {
        assert_idle_step(&step, "dwell expiry without visible change");
    }
    assert_eq!(rig.deadline(), Some(base + 375));

    let rev_before = rig.desk.ornament_visual_revision();
    let late = base + 250 + 10_000_000;
    let step = rig.loop_step(late);
    let rev_after = rig.desk.ornament_visual_revision();
    assert!(
        rev_after >= rev_before && rev_after <= rev_before + 1,
        "a single late tick advances at most one visual revision"
    );
    assert_eq!(step.update.visual_changed, rev_after > rev_before);
    if step.update.visual_changed {
        assert_one_full_frame(&step, SCREEN, "late tick bounded frame");
    } else {
        assert_idle_step(&step, "late tick no-change timeout");
    }
    let deadline = rig.deadline();
    assert!(
        deadline.is_none() || deadline == Some(late + 125),
        "late callback schedules one future cadence, not a backlog: {deadline:?}"
    );

    let step = rig.loop_step(late);
    assert_idle_step(&step, "repeated late timestamp");
    assert_eq!(rig.desk.ornament_visual_revision(), rev_after);
    assert_eq!(rig.deadline(), deadline);

    if let Some(next) = deadline {
        let step = rig.loop_step(next);
        if step.update.visual_changed {
            assert_one_full_frame(&step, SCREEN, "post-late growth frame");
        } else {
            assert_idle_step(&step, "post-late quiet timeout");
        }
        let next_deadline = rig.deadline();
        assert!(
            next_deadline.is_none() || next_deadline == Some(next + 125),
            "no catch-up backlog spiral after late tick: {next_deadline:?}"
        );
    }
}

#[test]
fn mature_static_desktop_has_no_ornament_deadline_or_idle_frames() {
    let orn = cfg(OrnamentTheme::Moss, 100, 125);
    let (mut rig, id) = SchedulerRig::new(with_orn(orn, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 700, 520));
    let base = 40_000u64;
    let step = rig.loop_step(base);
    assert_idle_step(&step, "base reconcile");

    let mut now = base;
    for _ in 0..4000 {
        let Some(deadline) = rig.deadline() else { break };
        now = deadline.max(now);
        let step = rig.loop_step(now);
        if step.update.visual_changed {
            assert_one_full_frame(&step, SCREEN, "growth frame");
        } else {
            assert_idle_step(&step, "unchanged growth timeout");
        }
    }
    assert_eq!(rig.deadline(), None, "mature no-sway desktop has no ornament deadline");
    assert!(rig.has_art(id), "mature ornaments retain their cached art");

    let rev = rig.desk.ornament_visual_revision();
    let phases = rig.presenter.phase_counts();
    let idle_before = rig.scheduler.stats().idle;
    for i in 1..=20u64 {
        let step = rig.loop_step(now + i * 1000);
        assert_eq!(step.update, OrnamentUpdate::default());
        assert_idle_step(&step, "future idle after maturity");
        assert_eq!(rig.desk.ornament_visual_revision(), rev);
        assert_eq!(rig.presenter.phase_counts(), phases);
    }
    assert_eq!(rig.scheduler.stats().idle, idle_before + 20);
    assert_eq!(rig.scheduler.pending_depth(), 0);
    assert_eq!(rig.scheduler.in_flight_depth(), 0);
}

#[test]
fn sway_only_eligible_moss_adds_periodic_deadlines() {
    let screen = Rectangle::from_coords(0, 0, 640, 480);
    let owner = Rectangle::from_coords(120, 100, 380, 300);
    let snap = [OrnamentWindowSnapshot {
        id: 7,
        outer: owner,
        z_position: 0,
        label: "plain",
        interacting: false,
    }];

    for theme in [
        OrnamentTheme::Pillars,
        OrnamentTheme::Serifs,
        OrnamentTheme::Filigree,
    ] {
        let mut manager = RioOrnamentManager::with_config(manager_cfg(theme, 500, true));
        manager.reconcile(&snap, screen, 0);
        let mut now = 0u64;
        let mut matured = false;
        for _ in 0..4000 {
            let Some(deadline) = manager.next_deadline() else {
                matured = true;
                break;
            };
            now = deadline.max(now);
            manager.tick(now, screen);
        }
        assert!(matured, "{theme:?} must mature within bound");
        assert_eq!(manager.next_deadline(), None, "{theme:?} never contributes sway deadlines");
    }

    let mut moss = RioOrnamentManager::with_config(manager_cfg(OrnamentTheme::Moss, 125, true));
    moss.reconcile(&snap, screen, 0);
    moss.tick(0, screen);
    let mut now = 0u64;
    let mut seen_art = false;
    for i in 0..40 {
        let deadline = moss.next_deadline().expect("moss sway deadline");
        assert!(deadline > now, "deadline must advance at tick {i}");
        now = deadline;
        moss.tick(now, screen);
        if !moss.quads_for_window(7).is_empty() {
            seen_art = true;
        }
        assert_eq!(
            moss.next_deadline(),
            Some(now + 125),
            "eligible mature moss sway remains periodic after tick {i}"
        );
    }
    assert!(seen_art, "moss sway ticks retain cached art");

    let mut quiet = RioOrnamentManager::with_config(manager_cfg(OrnamentTheme::Moss, 125, false));
    quiet.reconcile(&snap, screen, 0);
    let mut now = 0u64;
    let mut matured = false;
    for _ in 0..4000 {
        let Some(deadline) = quiet.next_deadline() else {
            matured = true;
            break;
        };
        now = deadline.max(now);
        quiet.tick(now, screen);
    }
    assert!(matured, "moss without sway matures to no deadline");
    assert_eq!(quiet.next_deadline(), None);
}

#[test]
fn noop_timeout_and_unchanged_sway_tick_emit_no_frame_or_ops() {
    let orn = Ornaments { vine_sway: true, ..cfg(OrnamentTheme::Moss, 0, 125) };
    let (mut rig, id) = SchedulerRig::new(with_orn(orn, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 700, 520));
    let base = 50_000u64;
    let step = rig.loop_step(base);
    if step.update.visual_changed {
        assert_one_full_frame(&step, SCREEN, "dwell 0 art frame");
    } else {
        assert_idle_step(&step, "dwell 0 without visuals");
    }

    let mut changed = 0usize;
    let mut quiet = 0usize;
    for _ in 0..240 {
        let Some(deadline) = rig.deadline() else { break };
        let before_rev = rig.desk.ornament_visual_revision();
        let step = rig.loop_step(deadline);
        let after_rev = rig.desk.ornament_visual_revision();
        assert_eq!(step.update.visual_changed, after_rev > before_rev);
        if step.update.visual_changed {
            assert_one_full_frame(&step, SCREEN, "changed sway frame");
            changed += 1;
        } else {
            assert_idle_step(&step, "no-op sway timeout");
            quiet += 1;
        }
        if changed >= 2 && quiet >= 3 {
            break;
        }
    }
    assert!(changed > 0, "sway must change some ticks");
    assert!(quiet > 0, "quantized sway must have no-op timeout ticks");

    let rev = rig.desk.ornament_visual_revision();
    let now = rig.now;
    let step = rig.loop_step(now);
    assert_idle_step(&step, "same timestamp sway no-op");
    assert_eq!(rig.desk.ornament_visual_revision(), rev);
}

#[test]
fn disabled_empty_hidden_and_swept_windows_have_no_deadlines_or_frames() {
    let (mut disabled_rig, _) = SchedulerRig::new(ResolvedDesktop::default());
    let step = disabled_rig.loop_step(1000);
    assert_eq!(step.update, OrnamentUpdate::default());
    assert_idle_step(&step, "disabled desktop");
    assert_eq!(disabled_rig.deadline(), None);
    let step = disabled_rig.loop_step(1_000_000);
    assert_idle_step(&step, "disabled future");
    assert_eq!(disabled_rig.deadline(), None);

    let orn = cfg(OrnamentTheme::Moss, 250, 125);
    let (mut empty_rig, startup) =
        SchedulerRig::new(with_orn(orn.clone(), ResolvedDesktop::default()));
    empty_rig.desk.remove_window(startup);
    let step = empty_rig.loop_step(2000);
    assert_eq!(step.update, OrnamentUpdate::default());
    assert_idle_step(&step, "empty desktop");
    assert_eq!(empty_rig.deadline(), None);

    let base = 60_000u64;
    let (mut hidden_rig, hidden) =
        SchedulerRig::new(with_orn(orn.clone(), ResolvedDesktop::default()));
    hidden_rig.desk.wm.set_geometry(hidden, Rectangle::from_coords(220, 180, 700, 520));
    let step = hidden_rig.loop_step(base);
    assert_idle_step(&step, "hidden initial");
    let mut now = base;
    for _ in 0..400 {
        if hidden_rig.has_art(hidden) {
            break;
        }
        let Some(deadline) = hidden_rig.deadline() else { break };
        now = deadline.max(now);
        let step = hidden_rig.loop_step(now);
        if step.update.visual_changed {
            assert_one_full_frame(&step, SCREEN, "pre-hide art frame");
        } else {
            assert_idle_step(&step, "pre-hide quiet tick");
        }
    }
    assert!(hidden_rig.has_art(hidden));
    hidden_rig.desk.wm.hide_window(hidden);
    let t = now + 1;
    let step = hidden_rig.loop_step(t);
    assert!(step.update.visual_changed);
    assert_one_full_frame(&step, SCREEN, "hide removal frame");
    assert!(hidden_rig.quads(hidden).is_empty());
    assert_eq!(hidden_rig.deadline(), None);
    let rev = hidden_rig.desk.ornament_visual_revision();
    let step = hidden_rig.loop_step(t + 1_000_000);
    assert_idle_step(&step, "hidden future timeout");
    assert_eq!(hidden_rig.desk.ornament_visual_revision(), rev);

    let (mut swept_rig, swept) = SchedulerRig::new(with_orn(orn, ResolvedDesktop::default()));
    swept_rig.desk.wm.set_geometry(swept, Rectangle::from_coords(220, 180, 700, 520));
    let step = swept_rig.loop_step(base);
    assert_idle_step(&step, "swept initial");
    let mut now = base;
    for _ in 0..400 {
        if swept_rig.has_art(swept) {
            break;
        }
        let Some(deadline) = swept_rig.deadline() else { break };
        now = deadline.max(now);
        let step = swept_rig.loop_step(now);
        if step.update.visual_changed {
            assert_one_full_frame(&step, SCREEN, "pre-sweep art frame");
        } else {
            assert_idle_step(&step, "pre-sweep quiet tick");
        }
    }
    assert!(swept_rig.has_art(swept));
    swept_rig.desk.drag = DragMode::Moving { id: swept, offset: Point::new(1, 1), button: 1 };
    let t = now + 1;
    let step = swept_rig.loop_step(t);
    assert!(step.update.visual_changed);
    assert_one_full_frame(&step, SCREEN, "sweep shed frame");
    assert!(swept_rig.quads(swept).is_empty());
    assert_eq!(swept_rig.deadline(), None);
    let rev = swept_rig.desk.ornament_visual_revision();
    let step = swept_rig.loop_step(t + 1_000_000);
    assert_idle_step(&step, "swept future timeout");
    assert_eq!(swept_rig.desk.ornament_visual_revision(), rev);
}

#[test]
fn frame_scheduler_depth_one_coalescing_with_native_style_sync_loop() {
    let orn = cfg(OrnamentTheme::Moss, 150, 125);
    let (mut rig, id) = SchedulerRig::new(with_orn(orn, ResolvedDesktop::default()));
    rig.desk.wm.set_geometry(id, Rectangle::from_coords(220, 180, 700, 520));
    let base = 70_000u64;
    let step = rig.loop_step(base);
    assert_idle_step(&step, "base reconcile");

    let mut now = base;
    let mut got_art = false;
    for _ in 0..400 {
        if rig.has_art(id) {
            got_art = true;
            break;
        }
        let Some(deadline) = rig.deadline() else { break };
        now = deadline.max(now);
        let step = rig.loop_step(now);
        if step.update.visual_changed {
            assert_one_full_frame(&step, SCREEN, "art transition frame");
        } else {
            assert_idle_step(&step, "pre-art quiet tick");
        }
    }
    assert!(got_art, "ornament art must appear");

    // One loop iteration carrying both a desktop change and an ornament tick:
    // one request through the depth-one scheduler, one complete presentation.
    let Some(deadline) = rig.deadline() else {
        panic!("growing ornaments must have a future deadline");
    };
    now = deadline.max(now);
    let before_requests = rig.scheduler.stats().requested;
    rig.desk.apply_shell_output(id, "term% burst\n");
    rig.mark_dirty();
    let step = rig.loop_step(now);
    if step.update.visual_changed {
        assert!(step.update.scheduling_bounds.is_some());
    }
    assert!(step.requested);
    assert!(step.presented);
    assert_full_frame_ops(&step.ops, SCREEN, "combined event and ornament frame");
    assert_eq!(rig.scheduler.stats().requested, before_requests + 1);
    assert_eq!(
        step.phases_after.layout_phases,
        step.phases_before.layout_phases + 1
    );
    assert_eq!(rig.scheduler.pending_depth(), 0);
    assert_eq!(rig.scheduler.in_flight_depth(), 0);

    // A burst of direct requests coalesces into the bounded pending slot and
    // drives exactly one complete frame through the production presenter.
    let requests_before = rig.scheduler.stats().requested;
    rig.desk.apply_shell_output(id, "term% burst 2\n");
    for _ in 0..1000 {
        rig.scheduler.request();
    }
    assert_eq!(rig.scheduler.pending_depth(), 1);
    let stats = rig.scheduler.stats();
    assert_eq!(stats.requested, requests_before + 1000);
    assert_eq!(stats.coalesced, 999);
    rig.surface.log.clear();
    let phases_before = rig.presenter.phase_counts();
    let perf_before = rig.presenter.perf(&rig.renderer);
    let ticket = rig.scheduler.begin_frame().expect("coalesced frame");
    assert_eq!(rig.scheduler.in_flight_depth(), 1);
    rig.presenter
        .present(&mut rig.surface, &mut rig.renderer, &rig.desk, FAR)
        .expect("coalesced present");
    let perf_after = rig.presenter.perf(&rig.renderer);
    assert!(perf_after.frames > perf_before.frames);
    assert!(rig.scheduler.complete(true));
    assert_eq!(rig.scheduler.pending_depth(), 0);
    assert_eq!(rig.scheduler.in_flight_depth(), 0);
    let _ = ticket.sequence;
    let ops = std::mem::take(&mut rig.surface.log);
    assert_full_frame_ops(&ops, SCREEN, "coalesced burst frame");
    let phases_after = rig.presenter.phase_counts();
    assert_eq!(phases_after.layout_phases, phases_before.layout_phases + 1);
    assert_eq!(phases_after.prepaint_phases, phases_before.prepaint_phases + 1);
    assert_eq!(phases_after.paint_phases, phases_before.paint_phases + 1);

    let phases = rig.presenter.phase_counts();
    for _ in 0..5 {
        let step = rig.loop_step(now);
        assert_idle_step(&step, "idle after coalesced drain");
    }
    assert_eq!(rig.presenter.phase_counts(), phases);
}
