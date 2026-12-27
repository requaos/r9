//! O5.2 host sustained-load, resource-admission, idle/scheduler, and
//! performance evidence for rio living window ornaments.
//!
//! Host evidence only (in-memory `SoftSurface`, real `FullScenePresenter`,
//! real retained `RioOrnamentManager` and themes, host `FrameScheduler`).
//! No physical V3D/Mali/VOP2/QEMU hardware claim is made. Private V3D/Mali
//! recovery state machines are not public from integration tests; the public
//! CPU equivalents (fresh presenter rebuild, asset invalidation, activation
//! retry, full-frame invalidation, screen resize) are exercised here instead.

use std::time::Instant;

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{
    OrnamentTheme, Ornaments, PillarFade, PillarLedges, ResolvedDesktop,
};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_gpui::FrameScheduler;
use rio::desktop::{
    DragMode, FullScenePresenter, GuiMode, PointerInput, ResizeCorner, SceneRenderer, SoftSurface,
    SurfaceOp, WindowedDesktop, apply_activation_at, prepare_style,
};
use rio::frame_phases::PhaseCounts;
use rio::ornament::{
    FiligreeTheme, MAX_GENERATOR_BYTES_PER_WINDOW, MAX_OCCUPANCY_GRID_BYTES,
    MAX_OCCUPANCY_GRID_BYTES_TOTAL, MAX_ORNAMENT_DIAGNOSTICS, MAX_ORNAMENT_MEMORY_BYTES_TOTAL,
    MAX_ORNAMENTED_WINDOWS, MAX_QUADS_PER_WINDOW, MAX_QUADS_TOTAL, MossTheme, OrnamentDiagnostic, OrnamentDiagnosticCode,
    OrnamentOverflow, OrnamentQuad, OrnamentResourceStats, OrnamentUpdate,
    OrnamentWindowSnapshot, PillarsTheme, RioOrnamentManager, ThemeContext, ThemeGenerator,
};
use rio::wallpaper::FsAssets;
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 1024, 768);
const SMALL_SCREEN: Rectangle = Rectangle::from_coords(0, 0, 960, 640);
const FAR: Point = Point::new(1010, 12);

fn ornaments_cfg(theme: OrnamentTheme, dwell: u32, tick: u32) -> Ornaments {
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

fn texture(rect: Rectangle, seed: u32) -> Image {
    let (w, h) = (rect.dx().max(1) as u32, rect.dy().max(1) as u32);
    let mut img = Image::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let r = ((x * 5 + y * 3 + seed * 17) & 0xFF) as u8;
            let g = ((x * 2 + y * 7 + seed * 29) & 0xFF) as u8;
            let b = ((x ^ y).wrapping_add(seed.wrapping_mul(13)).wrapping_mul(3) & 0xFF) as u8;
            img.set(x, y, Px::rgba(r, g, b, 255));
        }
    }
    img
}

fn assert_images_equal(actual: &Image, expected: &Image, what: &str) {
    assert_eq!((actual.width, actual.height), (expected.width, expected.height), "{what}: size");
    if let Some((i, a, e)) = actual
        .pixels
        .iter()
        .zip(&expected.pixels)
        .enumerate()
        .find_map(|(i, (a, e))| (a != e).then_some((i, *a, *e)))
    {
        let w = actual.width as usize;
        let count = actual.pixels.iter().zip(&expected.pixels).filter(|(a, e)| a != e).count();
        panic!(
            "{what}: {count} pixels differ, first at ({}, {}): actual {a:?} expected {e:?}",
            i % w,
            i / w
        );
    }
}

fn assert_quads_valid(quads: &[OrnamentQuad], owner: Rectangle, screen: Rectangle, what: &str) {
    let owner = owner.canonical();
    let screen = screen.canonical();
    assert!(
        quads.len() <= MAX_QUADS_PER_WINDOW,
        "{what}: {} quads exceed per-window cap {}",
        quads.len(),
        MAX_QUADS_PER_WINDOW
    );
    for (i, q) in quads.iter().enumerate() {
        assert!(!q.rect.is_empty(), "{what}: quad {i} is empty: {q:?}");
        assert!(
            q.rect.intersect(owner).is_none(),
            "{what}: quad {i} {:?} intrudes into owner {:?}",
            q.rect,
            owner
        );
        assert!(
            screen.contains_rect(q.rect),
            "{what}: quad {i} {:?} escapes screen {:?}",
            q.rect,
            screen
        );
    }
}

fn check_stats_caps(stats: OrnamentResourceStats, shed_floor: &mut u64, what: &str) {
    assert!(
        stats.windows <= MAX_ORNAMENTED_WINDOWS,
        "{what}: windows {} > cap {}",
        stats.windows,
        MAX_ORNAMENTED_WINDOWS
    );
    assert!(
        stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL,
        "{what}: bytes {} > cap {}",
        stats.bytes,
        MAX_ORNAMENT_MEMORY_BYTES_TOTAL
    );
    assert!(
        stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL,
        "{what}: grid_bytes {} > cap {}",
        stats.grid_bytes,
        MAX_OCCUPANCY_GRID_BYTES_TOTAL
    );
    assert!(
        stats.quads <= MAX_QUADS_TOTAL,
        "{what}: quads {} > cap {}",
        stats.quads,
        MAX_QUADS_TOTAL
    );
    assert!(
        stats.shed >= *shed_floor,
        "{what}: shed counter decreased {} -> {}",
        *shed_floor,
        stats.shed
    );
    *shed_floor = stats.shed;
}

fn assert_full_frame_ops(log: &[SurfaceOp], screen: Rectangle, what: &str) {
    let uploads: Vec<&SurfaceOp> =
        log.iter().filter(|op| matches!(op, SurfaceOp::Upload { .. })).collect();
    assert!(!uploads.is_empty(), "{what}: scheduled frame has no base upload: {log:?}");
    let opaque_bases = uploads
        .iter()
        .filter(|op| matches!(op, SurfaceOp::Upload { rect, blend: false } if *rect == screen))
        .count();
    assert_eq!(opaque_bases, 1, "{what}: exactly one complete opaque base upload; ops {log:?}");
    assert!(
        uploads.iter().all(|op| matches!(op, SurfaceOp::Upload { rect, .. } if *rect == screen)),
        "{what}: partial upload op present in {log:?}"
    );
    let shows: Vec<&SurfaceOp> =
        log.iter().filter(|op| matches!(op, SurfaceOp::Show(_))).collect();
    assert_eq!(shows.len(), 1, "{what}: exactly one complete show; ops {log:?}");
    assert_eq!(shows[0], &SurfaceOp::Show(screen), "{what}: show rect must be screen");
    assert!(
        log.iter().all(|op| !matches!(
            op,
            SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) if *rect != screen
        )),
        "{what}: partial upload/show op present in {log:?}"
    );
    let pointer_ops = log.iter().filter(|op| matches!(op, SurfaceOp::Pointer(_))).count();
    assert_eq!(pointer_ops, 1, "{what}: pointer drawn once after complete show: {log:?}");
}

fn screenshot_primitives(log: &[SurfaceOp]) -> usize {
    let uploads = log.iter().filter(|op| matches!(op, SurfaceOp::Upload { .. })).count();
    let guis = log.iter().filter(|op| matches!(op, SurfaceOp::Gui { .. })).count();
    let pointers = log.iter().filter(|op| matches!(op, SurfaceOp::Pointer(_))).count();
    uploads + guis + pointers
}

#[derive(Clone, Copy, Debug, Default)]
struct Peaks {
    windows: usize,
    bytes: usize,
    grid_bytes: usize,
    quads_total: usize,
    quads_per_window: usize,
    shed_total: u64,
    scene_primitives: usize,
    frame_logical_bytes: usize,
}

fn frame_logical_bytes(screen: Rectangle) -> usize {
    let w = screen.dx().max(0) as usize;
    let h = screen.dy().max(0) as usize;
    let pixels = w.saturating_mul(h);
    // screen_image (base) header + pixels, plus hidden layer, screen, retained.
    60usize
        .saturating_add(pixels.saturating_mul(4))
        .saturating_add(pixels.saturating_mul(3).saturating_mul(core::mem::size_of::<Px>()))
}

struct SceneStep {
    update: OrnamentUpdate,
    presented: bool,
    ops: Vec<SurfaceOp>,
    phases_before: PhaseCounts,
    phases_after: PhaseCounts,
}

struct SceneRig {
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    surface: SoftSurface,
    presenter: FullScenePresenter,
    scheduler: FrameScheduler,
    screen: Rectangle,
    now: u64,
    dirty: bool,
    tick_ns: Vec<u64>,
    frame_ns: Vec<u64>,
    peak_pending: usize,
    peak_in_flight: usize,
    presented_frames: usize,
    noop_frames: usize,
}

impl SceneRig {
    fn new(resolved: ResolvedDesktop, screen: Rectangle) -> (Self, WinId) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        let (desk, startup) = WindowedDesktop::with_style(screen, prepared.style);
        let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        (
            Self {
                desk,
                renderer,
                surface: SoftSurface::new(screen),
                presenter: FullScenePresenter::new(GuiMode::Composite),
                scheduler: FrameScheduler::new(),
                screen,
                now: 0,
                dirty: false,
                tick_ns: Vec::new(),
                frame_ns: Vec::new(),
                peak_pending: 0,
                peak_in_flight: 0,
                presented_frames: 0,
                noop_frames: 0,
            },
            startup,
        )
    }

    fn set_resolved_at(&mut self, resolved: ResolvedDesktop, now: u64) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        self.desk.set_style_at(prepared.style, now);
        self.renderer.set_font(prepared.font);
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn sync_ornaments(&mut self, now: u64) -> (OrnamentUpdate, u64) {
        self.now = now;
        let start = Instant::now();
        let update = self.desk.sync_ornaments(now);
        let tick_ns = start.elapsed().as_nanos().max(1) as u64;
        self.tick_ns.push(tick_ns);
        if update.visual_changed {
            if let Some(rect) = update.scheduling_bounds {
                self.presenter.invalidate(rect);
            }
            self.dirty = true;
        }
        (update, tick_ns)
    }

    fn frame_from_sync(
        &mut self,
        update: OrnamentUpdate,
        _tick_ns: u64,
        at: Point,
        burst_requests: usize,
        what: &str,
    ) -> SceneStep {
        if self.dirty {
            self.scheduler.request();
            self.dirty = false;
        }
        let phases_before = self.presenter.phase_counts();
        self.surface.log.clear();
        let mut pending_peak = self.scheduler.pending_depth();
        let mut in_flight_peak = self.scheduler.in_flight_depth();
        let (ops, presented) = if let Some(_ticket) = self.scheduler.begin_frame() {
            pending_peak = pending_peak.max(self.scheduler.pending_depth());
            in_flight_peak = in_flight_peak.max(self.scheduler.in_flight_depth());
            for _ in 0..burst_requests {
                self.scheduler.request();
            }
            pending_peak = pending_peak.max(self.scheduler.pending_depth());
            in_flight_peak = in_flight_peak.max(self.scheduler.in_flight_depth());
            let start = Instant::now();
            self.presenter
                .present(&mut self.surface, &mut self.renderer, &self.desk, at)
                .expect("present scheduled frame");
            let frame_ns = start.elapsed().as_nanos().max(1) as u64;
            let ops = std::mem::take(&mut self.surface.log);
            let presented = !ops.is_empty();
            if presented {
                self.frame_ns.push(frame_ns);
                self.presented_frames += 1;
            }
            self.scheduler.complete(presented);
            (ops, presented)
        } else {
            let ops = std::mem::take(&mut self.surface.log);
            assert!(ops.is_empty(), "{what}: idle begin_frame emitted ops {ops:?}");
            (ops, false)
        };
        pending_peak = pending_peak.max(self.scheduler.pending_depth());
        in_flight_peak = in_flight_peak.max(self.scheduler.in_flight_depth());
        self.peak_pending = self.peak_pending.max(pending_peak);
        self.peak_in_flight = self.peak_in_flight.max(in_flight_peak);
        assert!(pending_peak <= 1, "{what}: pending depth {pending_peak} > 1");
        assert!(in_flight_peak <= 1, "{what}: in-flight depth {in_flight_peak} > 1");
        let phases_after = self.presenter.phase_counts();
        if presented {
            assert_full_frame_ops(&ops, self.screen, what);
            assert_eq!(
                phases_after,
                PhaseCounts {
                    layout_phases: phases_before.layout_phases + 1,
                    prepaint_phases: phases_before.prepaint_phases + 1,
                    paint_phases: phases_before.paint_phases + 1,
                },
                "{what}: presented frame must run Layout -> Prepaint -> Paint once"
            );
        } else {
            assert!(ops.is_empty(), "{what}: unpresented frame emitted ops {ops:?}");
            assert_eq!(phases_after, phases_before, "{what}: no-op frame ran phases");
            self.noop_frames += 1;
        }
        SceneStep { update, presented, ops, phases_before, phases_after }
    }

    fn frame_step(
        &mut self,
        now: u64,
        at: Point,
        burst_requests: usize,
        what: &str,
    ) -> SceneStep {
        let (update, tick_ns) = self.sync_ornaments(now);
        self.frame_from_sync(update, tick_ns, at, burst_requests, what)
    }

    fn full_oracle(&self, at: Point) -> SoftSurface {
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

    fn assert_matches_oracle(&self, at: Point, what: &str) -> usize {
        let oracle = self.full_oracle(at);
        assert_images_equal(&self.surface.screen, &oracle.screen, &format!("{what} screen"));
        assert_images_equal(&self.surface.retained, &oracle.retained, &format!("{what} retained"));
        let img = self.presenter.screen_image();
        let w = self.screen.dx().max(0) as usize;
        let h = self.screen.dy().max(0) as usize;
        assert_eq!(img.len(), 60 + w * h * 4, "{what}: public screen_image size");
        1
    }

    fn validate_live_state(&self, peaks: &mut Peaks, shed_floor: &mut u64, what: &str) {
        let stats = self.desk.ornaments.resource_stats();
        check_stats_caps(stats, shed_floor, what);
        let mut total_quads = 0usize;
        for (&id, win) in self.desk.wm.windows() {
            let quads = self.desk.ornaments.quads_for_window(id);
            assert_quads_valid(quads, win.rect, self.screen, &format!("{what} window {id}"));
            total_quads += quads.len();
            peaks.quads_per_window = peaks.quads_per_window.max(quads.len());
        }
        assert_eq!(total_quads, stats.quads, "{what}: summed window quads != resource_stats.quads");
        assert_eq!(
            (self.surface.screen.width, self.surface.screen.height),
            (self.screen.dx().max(0) as u32, self.screen.dy().max(0) as u32),
            "{what}: surface screen size"
        );
        assert_eq!(
            (self.surface.retained.width, self.surface.retained.height),
            (self.screen.dx().max(0) as u32, self.screen.dy().max(0) as u32),
            "{what}: surface retained size"
        );
        peaks.windows = peaks.windows.max(stats.windows);
        peaks.bytes = peaks.bytes.max(stats.bytes);
        peaks.grid_bytes = peaks.grid_bytes.max(stats.grid_bytes);
        peaks.quads_total = peaks.quads_total.max(stats.quads);
        peaks.shed_total = peaks.shed_total.max(stats.shed);
        peaks.frame_logical_bytes =
            peaks.frame_logical_bytes.max(frame_logical_bytes(self.screen));
        assert!(self.scheduler.pending_depth() <= 1, "{what}: scheduler pending depth");
        assert!(self.scheduler.in_flight_depth() <= 1, "{what}: scheduler in-flight depth");
    }
}

fn percentile_us(samples: &[u64], numerator: usize, denominator: usize) -> f64 {
    assert!(!samples.is_empty(), "percentile of empty samples");
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let rank = (sorted.len() * numerator).div_ceil(denominator).clamp(1, sorted.len());
    sorted[rank - 1] as f64 / 1000.0
}

fn machine_line() -> String {
    let machine = std::process::Command::new("uname")
        .args(["-srm"])
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().replace(' ', "_"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}_{}", std::env::consts::OS, std::env::consts::ARCH));
    let profile = if cfg!(debug_assertions) { "dev" } else { "release" };
    format!(
        "machine={machine} arch={} os={} profile={profile} panic_abort={}",
        std::env::consts::ARCH,
        std::env::consts::OS,
        cfg!(panic = "abort")
    )
}

fn snap<'a>(
    id: WinId,
    outer: Rectangle,
    z: u32,
    label: &'a str,
    interacting: bool,
) -> OrnamentWindowSnapshot<'a> {
    OrnamentWindowSnapshot { id, outer, z_position: z, label, interacting }
}

fn context<'a>(
    id: WinId,
    outer: Rectangle,
    screen: Rectangle,
    theme: OrnamentTheme,
) -> ThemeContext<'a> {
    ThemeContext {
        id,
        outer,
        screen,
        theme,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway: false,
        ledges: &[],
    }
}

fn validate_manager_quads(
    manager: &RioOrnamentManager,
    windows: &[(WinId, Rectangle)],
    screen: Rectangle,
    shed_floor: &mut u64,
    peaks: &mut Peaks,
    what: &str,
) {
    let stats = manager.resource_stats();
    check_stats_caps(stats, shed_floor, what);
    let mut total = 0usize;
    for &(id, outer) in windows {
        let quads = manager.quads_for_window(id);
        assert_quads_valid(quads, outer, screen, &format!("{what} window {id}"));
        total += quads.len();
        peaks.quads_per_window = peaks.quads_per_window.max(quads.len());
        peaks.windows = peaks.windows.max(stats.windows);
        peaks.bytes = peaks.bytes.max(stats.bytes);
        peaks.grid_bytes = peaks.grid_bytes.max(stats.grid_bytes);
        peaks.quads_total = peaks.quads_total.max(stats.quads);
        peaks.shed_total = peaks.shed_total.max(stats.shed);
    }
    assert_eq!(total, stats.quads, "{what}: summed manager quads != stats.quads");
}

#[test]
fn sustained_four_theme_scene_lifecycle_config_fallback_and_oracle() {
    let base_ornaments = ornaments_cfg(OrnamentTheme::ByLabel, 150, 125);
    let base_resolved = with_orn(base_ornaments.clone(), ResolvedDesktop::default());
    let (mut rig, w_moss) = SceneRig::new(base_resolved.clone(), SCREEN);
    rig.desk.wm.set_geometry(w_moss, Rectangle::from_coords(60, 60, 360, 260));
    rig.desk.wm.window_mut(w_moss).unwrap().label = "garden".into();

    let w_stats = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(280, 480, 640, 680)),
        Some("stats"),
    );
    let w_serifs = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(520, 60, 860, 300)),
        Some("acme"),
    );
    let w_filigree = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(590, 250, 980, 600)),
        Some("proof"),
    );
    let w_gui = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(640, 40, 1000, 280)),
        Some("viewer"),
    );
    let w_extra = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(120, 360, 430, 650)),
        Some("workspace"),
    );
    let all_ids = [w_moss, w_stats, w_serifs, w_filigree, w_gui, w_extra];
    for &(id, text) in &[
        (w_moss, "term% moss garden\nline two\n"),
        (w_stats, "term% stats window\nline two\n"),
        (w_serifs, "term% acme serifs\nline two\n"),
        (w_filigree, "term% proof filigree\nline two\n"),
        (w_gui, "term% viewer gui\n"),
        (w_extra, "term% workspace\n"),
    ] {
        assert!(rig.desk.apply_shell_output(id, text), "initial output for {id}");
    }
    rig.desk.terms.get_mut(&w_gui).unwrap().gui_active = true;
    let gui_publish = rig.desk.geometry(w_gui).unwrap().publish().expect("gui publish");
    rig.surface.set_gui(w_gui, gui_publish, texture(gui_publish, 7));

    let mut peaks = Peaks::default();
    let mut shed_floor = 0u64;
    let mut oracle_samples = 0usize;
    let mut now = 10_000u64;
    let at = FAR;

    let initial = rig.frame_step(now, at, 0, "initial reconcile");
    assert!(!initial.presented);
    assert!(!initial.update.visual_changed);
    rig.validate_live_state(&mut peaks, &mut shed_floor, "initial reconcile");

    let primary = [w_moss, w_stats, w_serifs, w_filigree];
    let mut guard = 0usize;
    while !primary
        .iter()
        .all(|&id| !rig.desk.ornaments.quads_for_window(id).is_empty())
    {
        let Some(deadline) = rig.desk.next_ornament_deadline() else {
            panic!("no deadline while waiting for all four theme arts");
        };
        now = deadline.max(now);
        let step = rig.frame_step(now, at, 0, "initial art growth");
        if step.update.visual_changed {
            assert!(step.presented, "initial art change must present");
        }
        rig.validate_live_state(&mut peaks, &mut shed_floor, "initial art growth");
        guard += 1;
        assert!(guard < 500, "four-theme art did not appear within 500 deadlines");
    }
    for &id in &primary {
        assert!(
            !rig.desk.ornaments.quads_for_window(id).is_empty(),
            "primary theme window {id} lacks art"
        );
    }
    oracle_samples += rig.assert_matches_oracle(at, "initial four-theme art");

    let mut next_now = now;
    let mut hidden_extra = false;
    let mut sticky_moss = false;
    let mut on_desk2 = false;
    let mut gui_seed = 100u32;
    let mut temp_ids: Vec<WinId> = Vec::new();
    let mut terminal_seed = 0u32;
    let mut screen_resized = false;

    for cycle in 0..5usize {
        for step_idx in 0..14usize {
            if !matches!(step_idx, 3 | 6 | 7 | 9) {
                next_now += 200;
            }
            let step_now = next_now;
            let what = format!("sustained cycle {cycle} step {step_idx}");
            let mut burst = 0usize;
            let mut oracle_here = false;
            let mut pre_step: Option<SceneStep> = None;

            match step_idx {
                0 => {
                    let target = all_ids[(cycle * 3 + terminal_seed as usize) % all_ids.len()];
                    terminal_seed = terminal_seed.wrapping_add(1);
                    let line = format!(
                        "\x1b[38;2;{};{};{}mterm% sustained c{cycle}s{step_idx} seed {terminal_seed}\x1b[0m\n",
                        (cycle * 41 + step_idx * 13 + 20) % 255,
                        (cycle * 29 + 60) % 255,
                        (cycle * 53 + 90) % 255
                    );
                    assert!(rig.desk.apply_shell_output(target, &line), "{what}: terminal update");
                    rig.mark_dirty();
                }
                1 => {
                    let w = rig.screen.dx();
                    let h = rig.screen.dy();
                    rig.desk.mouse.xy = Point::new(
                        8 + ((cycle as i32 * 53 + step_idx as i32 * 37) % (w - 16).max(1)),
                        8 + ((cycle as i32 * 31 + step_idx as i32 * 19) % (h - 16).max(1)),
                    );
                    rig.mark_dirty();
                }
                2 => {
                    gui_seed = gui_seed.wrapping_add(7);
                    match cycle {
                        0 | 3 => {
                            if let Some(&id) = all_ids.iter().find(|&&id| {
                                rig.desk.terms.get(&id).is_some_and(|t| t.gui_active)
                            }) {
                                let publish =
                                    rig.desk.geometry(id).and_then(|g| g.publish()).unwrap();
                                rig.surface.set_gui(id, publish, texture(publish, gui_seed));
                                rig.presenter.invalidate(publish);
                                rig.mark_dirty();
                            }
                        }
                        1 => {
                            rig.desk.terms.get_mut(&w_gui).unwrap().gui_active = false;
                            assert!(rig.desk.apply_shell_output(w_gui, "term% gui exited\n"));
                            rig.mark_dirty();
                        }
                        2 => {
                            let id = rig.desk.alloc_term_window_with_label(
                                Some(Rectangle::from_coords(660, 50, 1010, 290)),
                                Some("viewer"),
                            );
                            rig.desk.terms.get_mut(&id).unwrap().gui_active = true;
                            assert!(rig.desk.apply_shell_output(id, "term% new gui client\n"));
                            let publish =
                                rig.desk.geometry(id).and_then(|g| g.publish()).unwrap();
                            rig.surface.set_gui(id, publish, texture(publish, gui_seed));
                            temp_ids.push(id);
                            rig.mark_dirty();
                        }
                        _ => {
                            if let Some(id) = temp_ids.pop() {
                                rig.desk.remove_window(id);
                            } else if let Some(&id) = all_ids.iter().find(|&&id| {
                                rig.desk.terms.get(&id).is_some_and(|t| t.gui_active)
                            }) {
                                let publish =
                                    rig.desk.geometry(id).and_then(|g| g.publish()).unwrap();
                                rig.surface.set_gui(id, publish, texture(publish, gui_seed));
                                rig.presenter.invalidate(publish);
                            }
                            rig.mark_dirty();
                        }
                    }
                    if cycle == 0 {
                        oracle_here = true;
                    }
                }
                3 => {
                    let target = all_ids[(cycle + 1) % all_ids.len()];
                    if cycle % 2 == 0 {
                        rig.desk.wm.focus_and_raise(target);
                    } else {
                        rig.desk.wm.lower(target);
                    }
                    rig.mark_dirty();
                }
                4 => {
                    let x0 = 24 + (cycle as i32 * 17) % 80;
                    let y0 = 24 + (cycle as i32 * 11) % 50;
                    let x1 = (x0 + 180).min(rig.screen.max.x - 10);
                    let y1 = (y0 + 120).min(rig.screen.max.y - 10);
                    rig.desk.drag = DragMode::SweepNew {
                        start: Some(Point::new(x0, y0)),
                        current: Point::new(x1, y1),
                        button: 3,
                    };
                    assert!(rig.desk.sweep_outline().is_some());
                    rig.mark_dirty();
                }
                5 => {
                    rig.desk.drag = DragMode::None;
                    assert!(rig.desk.sweep_outline().is_none());
                    rig.mark_dirty();
                }
                6 => {
                    let target = match cycle {
                        0 => w_moss,
                        1 => w_stats,
                        2 => w_serifs,
                        3 => w_filigree,
                        _ => w_extra,
                    };
                    let others: Vec<(WinId, Vec<OrnamentQuad>)> = all_ids
                        .iter()
                        .copied()
                        .filter(|&id| id != target)
                        .map(|id| (id, rig.desk.ornaments.quads_for_window(id).to_vec()))
                        .collect();
                    match cycle {
                        0 => {
                            rig.desk.drag = DragMode::Moving {
                                id: target,
                                offset: Point::new(3, 3),
                                button: 1,
                            };
                        }
                        1 => {
                            let orig = rig.desk.wm.window(target).unwrap().rect;
                            rig.desk.drag = DragMode::Resizing {
                                id: target,
                                corner: ResizeCorner::SE,
                                anchor: Point::new(0, 0),
                                orig,
                            };
                        }
                        2 => {
                            rig.desk.drag = DragMode::SweepResize {
                                id: target,
                                start: Some(Point::new(10, 10)),
                                current: Point::new(40, 40),
                                button: 1,
                            };
                        }
                        3 => {
                            let r = rig.desk.wm.window(target).unwrap().rect;
                            rig.desk.wm.set_geometry(
                                target,
                                Rectangle::from_coords(
                                    r.min.x + 9,
                                    r.min.y + 7,
                                    r.max.x + 9,
                                    r.max.y + 7,
                                ),
                            );
                        }
                        _ => {
                            let r = rig.desk.wm.window(target).unwrap().rect;
                            rig.desk.wm.set_geometry(
                                target,
                                Rectangle::from_coords(r.min.x, r.min.y, r.max.x - 12, r.max.y - 10),
                            );
                        }
                    }
                    let (update, tick_ns) = rig.sync_ornaments(step_now);
                    assert!(update.visual_changed, "{what}: move/resize/sweep must shed");
                    assert!(
                        rig.desk.ornaments.quads_for_window(target).is_empty(),
                        "{what}: affected window {target} must be shed"
                    );
                    for (id, before) in &others {
                        if *id != w_stats {
                            assert_eq!(
                                rig.desk.ornaments.quads_for_window(*id),
                                before.as_slice(),
                                "{what}: unrelated window {id} art disturbed"
                            );
                        }
                    }
                    rig.validate_live_state(&mut peaks, &mut shed_floor, &what);
                    pre_step = Some(rig.frame_from_sync(update, tick_ns, at, 0, &what));
                    if cycle == 0 {
                        oracle_here = true;
                    }
                }
                7 => {
                    if matches!(rig.desk.drag, DragMode::Moving { .. } | DragMode::Resizing { .. } | DragMode::SweepResize { .. })
                    {
                        rig.desk.drag = DragMode::None;
                        rig.desk.cancel_pointer();
                        rig.mark_dirty();
                    }
                }
                8 => match cycle {
                    0 => {
                        rig.desk.wm.hide_window(w_extra);
                        hidden_extra = true;
                        rig.mark_dirty();
                    }
                    1 => {
                        rig.desk.wm.unhide_window(w_extra);
                        hidden_extra = false;
                        rig.mark_dirty();
                    }
                    2 => {
                        assert!(!on_desk2);
                        rig.desk.wm.move_to_vdesk(w_extra, 2).unwrap();
                        rig.mark_dirty();
                        oracle_here = true;
                    }
                    3 => {
                        let id = rig.desk.alloc_term_window_with_label(
                            Some(Rectangle::from_coords(60, 500, 380, 720)),
                            Some("gone"),
                        );
                        assert!(rig.desk.apply_shell_output(id, "term% temp remove\n"));
                        temp_ids.push(id);
                        rig.mark_dirty();
                    }
                    _ => {
                        let id = rig.desk.alloc_term_window_with_label(
                            Some(Rectangle::from_coords(700, 520, 980, 720)),
                            Some("gone-close"),
                        );
                        assert!(rig.desk.apply_shell_output(id, "term% temp close\n"));
                        temp_ids.push(id);
                        rig.mark_dirty();
                    }
                },
                9 => match cycle {
                    0 => {}
                    1 => {
                        assert!(!on_desk2);
                        let moss_before = rig.desk.ornaments.quads_for_window(w_moss).to_vec();
                        assert!(!moss_before.is_empty(), "sticky moss window must retain art");
                        rig.desk.wm.set_sticky(w_moss, true);
                        sticky_moss = true;
                        rig.desk
                            .wm
                            .execute_vdesk_script("new local desk2\nfocus 2\n")
                            .unwrap();
                        on_desk2 = true;
                        rig.mark_dirty();
                        let (update, tick_ns) = rig.sync_ornaments(step_now);
                        assert!(update.visual_changed, "workspace switch removes off-workspace art");
                        assert_eq!(rig.desk.wm.visible_windows(), vec![w_moss]);
                        assert_eq!(
                            rig.desk.ornaments.quads_for_window(w_moss),
                            moss_before.as_slice()
                        );
                        assert_eq!(rig.desk.ornaments.resource_stats().windows, 1);
                        for &id in &all_ids {
                            if id != w_moss {
                                assert!(rig.desk.ornaments.quads_for_window(id).is_empty());
                            }
                        }
                        rig.validate_live_state(&mut peaks, &mut shed_floor, &what);
                        pre_step = Some(rig.frame_from_sync(update, tick_ns, at, 0, &what));
                        oracle_here = true;
                    }
                    2 => {
                        assert!(sticky_moss && !on_desk2);
                        let moss_before = rig.desk.ornaments.quads_for_window(w_moss).to_vec();
                        rig.desk.wm.set_sticky(w_moss, false);
                        sticky_moss = false;
                        rig.desk.wm.move_to_vdesk(w_extra, 1).unwrap();
                        rig.mark_dirty();
                        let (update, tick_ns) = rig.sync_ornaments(step_now);
                        if !moss_before.is_empty() {
                            assert_eq!(
                                rig.desk.ornaments.quads_for_window(w_moss),
                                moss_before.as_slice(),
                                "clearing sticky keeps still-visible moss state"
                            );
                        }
                        pre_step = Some(rig.frame_from_sync(update, tick_ns, at, 0, &what));
                    }
                    3 | 4 => {
                        if let Some(id) = temp_ids.pop()
                            && rig.desk.terms.contains_key(&id)
                        {
                            if cycle == 3 {
                                assert!(rig.desk.remove_window(id), "remove temp window");
                            } else {
                                assert!(rig.desk.wm.close_window(id), "close temp window");
                                rig.desk.terms.remove(&id);
                            }
                            assert!(rig.desk.ornaments.quads_for_window(id).is_empty());
                            rig.mark_dirty();
                        }
                    }
                    _ => {}
                },
                10 => {
                    if on_desk2 {
                        rig.desk.wm.execute_vdesk_script("focus 1\n").unwrap();
                        on_desk2 = false;
                    }
                    match cycle {
                        0 => {
                            let mut resolved = rig.desk.style.resolved.clone();
                            resolved.ornaments.enable = false;
                            rig.set_resolved_at(resolved, step_now);
                        }
                        1 => {
                            let resolved = with_orn(
                                ornaments_cfg(OrnamentTheme::Moss, 150, 125),
                                ResolvedDesktop::default(),
                            );
                            rig.set_resolved_at(resolved, step_now);
                        }
                        2 => {
                            let mut cfg = ornaments_cfg(OrnamentTheme::Pillars, 150, 125);
                            cfg.pillar_fade = PillarFade::SmoothAlpha;
                            let resolved = with_orn(cfg, ResolvedDesktop::default());
                            rig.set_resolved_at(resolved, step_now);
                        }
                        3 => {
                            let resolved = with_orn(
                                ornaments_cfg(OrnamentTheme::Filigree, 150, 125),
                                ResolvedDesktop::default(),
                            );
                            rig.set_resolved_at(resolved, step_now);
                        }
                        _ => {
                            if screen_resized {
                                rig.desk.resize_screen(SCREEN);
                                rig.screen = SCREEN;
                                rig.surface = SoftSurface::new(SCREEN);
                                let live: Vec<(WinId, Rectangle)> = rig
                                    .desk
                                    .terms
                                    .iter()
                                    .filter(|(_, t)| t.gui_active)
                                    .filter_map(|(&id, _)| {
                                        let publish =
                                            rig.desk.geometry(id).and_then(|g| g.publish())?;
                                        Some((id, publish))
                                    })
                                    .collect();
                                for (id, publish) in live {
                                    rig.surface
                                        .set_gui(id, publish, texture(publish, 211 ^ id));
                                }
                                rig.presenter.invalidate_all();
                                screen_resized = false;
                            }
                        }
                    }
                    rig.mark_dirty();
                }
                11 => {
                    match cycle {
                        0 => {
                            rig.set_resolved_at(base_resolved.clone(), step_now);
                            rig.mark_dirty();
                        }
                        1 => {
                            let resolved = with_orn(
                                ornaments_cfg(OrnamentTheme::Moss, 80, 60),
                                ResolvedDesktop::default(),
                            );
                            rig.set_resolved_at(resolved, step_now);
                            rig.mark_dirty();
                        }
                        2 => {
                            let mut cfg = ornaments_cfg(OrnamentTheme::Pillars, 150, 125);
                            cfg.pillar_fade = PillarFade::SmoothAlpha;
                            cfg.pillar_ledges = PillarLedges::ScreenBottom;
                            let resolved = with_orn(cfg, ResolvedDesktop::default());
                            rig.set_resolved_at(resolved, step_now);
                            rig.mark_dirty();
                        }
                        3 => {
                            let mut cfg = ornaments_cfg(OrnamentTheme::Moss, 150, 125);
                            cfg.vine_sway = true;
                            let resolved = with_orn(cfg, ResolvedDesktop::default());
                            rig.set_resolved_at(resolved, step_now);
                            rig.mark_dirty();
                        }
                        _ => {
                            rig.presenter.invalidate(Rectangle::from_coords(4, 4, 40, 40));
                            rig.mark_dirty();
                        }
                    }
                }
                12 => {
                    match cycle {
                        0 => {
                            rig.presenter.invalidate_all();
                            rig.mark_dirty();
                            oracle_here = true;
                        }
                        1 => {
                            let resolved = rig.desk.style.resolved.clone();
                            let prepared = prepare_style(&resolved, &StdFontSource);
                            let mut input = PointerInput::new(&resolved.input);
                            let notes = apply_activation_at(
                                &mut rig.desk,
                                &mut rig.renderer,
                                &mut input,
                                prepared,
                                true,
                                step_now,
                            );
                            assert!(notes.is_empty(), "{what}: activation notes {notes:?}");
                            rig.mark_dirty();
                            oracle_here = true;
                        }
                        2 => {
                            let resolved = with_orn(
                                ornaments_cfg(OrnamentTheme::Serifs, 150, 125),
                                ResolvedDesktop::default(),
                            );
                            rig.set_resolved_at(resolved, step_now);
                            rig.mark_dirty();
                            burst = 25;
                        }
                        3 => {
                            let resolved = with_orn(
                                ornaments_cfg(OrnamentTheme::ByLabel, 150, 125),
                                ResolvedDesktop::default(),
                            );
                            rig.set_resolved_at(resolved, step_now);
                            rig.mark_dirty();
                            oracle_here = true;
                        }
                        _ => {
                            assert!(rig.desk.apply_shell_output(w_moss, "term% fallback probe\n"));
                            rig.mark_dirty();
                        }
                    }
                }
                _ => match cycle {
                    0 => {
                        rig.presenter = FullScenePresenter::new(GuiMode::Composite);
                        rig.mark_dirty();
                        oracle_here = true;
                    }
                    1 => {
                        rig.presenter.invalidate(Rectangle::from_coords(8, 8, 40, 40));
                        rig.mark_dirty();
                        oracle_here = true;
                    }
                    2 => {
                        assert_eq!(rig.scheduler.pending_depth(), 1, "burst must leave pending slot");
                        assert!(rig.desk.apply_shell_output(w_stats, "term% coalesced follow-up\n"));
                        rig.mark_dirty();
                        oracle_here = true;
                    }
                    3 => {
                        assert_eq!(rig.desk.ornaments.config(), &base_ornaments);
                        rig.desk.resize_screen(SMALL_SCREEN);
                        rig.screen = SMALL_SCREEN;
                        rig.surface = SoftSurface::new(SMALL_SCREEN);
                        let live: Vec<(WinId, Rectangle)> = rig
                            .desk
                            .terms
                            .iter()
                            .filter(|(_, t)| t.gui_active)
                            .filter_map(|(&id, _)| {
                                let publish =
                                    rig.desk.geometry(id).and_then(|g| g.publish())?;
                                Some((id, publish))
                            })
                            .collect();
                        for (id, publish) in live {
                            rig.surface.set_gui(id, publish, texture(publish, 173 ^ id));
                        }
                        rig.presenter.invalidate_all();
                        screen_resized = true;
                        rig.mark_dirty();
                        oracle_here = true;
                    }
                    _ => {
                        rig.presenter = FullScenePresenter::new(GuiMode::Composite);
                        rig.mark_dirty();
                        oracle_here = true;
                    }
                },
            }

            let step = if let Some(pre_step) = pre_step {
                pre_step
            } else {
                rig.frame_step(step_now, at, burst, &what)
            };
            if step.update.visual_changed && !step.presented {
                assert_eq!(burst, 0, "{what}: visual change under burst must present");
            }
            if step.presented {
                peaks.scene_primitives =
                    peaks.scene_primitives.max(screenshot_primitives(&step.ops));
            }
            rig.validate_live_state(&mut peaks, &mut shed_floor, &what);
            if step.presented {
                assert_eq!(
                    step.phases_after.layout_phases,
                    step.phases_before.layout_phases + 1
                );
                assert_eq!(step.phases_after.paint_phases, step.phases_before.paint_phases + 1);
            }

            match (cycle, step_idx) {
                (0, 10) => {
                    let stats = rig.desk.ornaments.resource_stats();
                    assert_eq!(stats.windows, 0, "disabled desktop clears entries");
                    assert_eq!(stats.bytes, 0);
                    assert_eq!(stats.grid_bytes, 0);
                    assert_eq!(stats.quads, 0);
                    assert_eq!(rig.desk.next_ornament_deadline(), None);
                    for &id in &all_ids {
                        assert!(rig.desk.ornaments.quads_for_window(id).is_empty());
                    }
                }
                (0, 11) => {
                    assert_eq!(rig.desk.ornaments.resource_stats().quads, 0);
                    assert!(rig.desk.next_ornament_deadline().is_some());
                }
                (1, 10) => {
                    assert!(!on_desk2, "returned to desk1 before config churn");
                    assert_eq!(rig.desk.ornaments.config().default_theme, OrnamentTheme::Moss);
                    assert_eq!(rig.desk.ornaments.config().dwell_delay_ms, 150);
                }
                (2, 8) => {
                    assert!(!rig.desk.wm.visible_windows().contains(&w_extra));
                    assert!(rig.desk.ornaments.quads_for_window(w_extra).is_empty());
                    assert_eq!(
                        rig.desk.ornaments.resource_stats().windows,
                        rig.desk.wm.visible_windows().len()
                    );
                }
                (2, 9) => {
                    assert!(!sticky_moss);
                    assert!(rig.desk.wm.visible_windows().contains(&w_extra));
                    assert!(rig.desk.ornaments.quads_for_window(w_extra).is_empty());
                    assert_eq!(
                        rig.desk.ornaments.resource_stats().windows,
                        rig.desk.wm.visible_windows().len()
                    );
                }
                (1, 11) => {
                    assert_eq!(rig.desk.ornaments.config().dwell_delay_ms, 80);
                    assert_eq!(rig.desk.ornaments.config().growth_tick_ms, 60);
                }
                (2, 10) => {
                    assert_eq!(
                        rig.desk.ornaments.config().default_theme,
                        OrnamentTheme::Pillars
                    );
                    assert_eq!(rig.desk.ornaments.config().pillar_fade, PillarFade::SmoothAlpha);
                }
                (2, 11) => {
                    assert_eq!(
                        rig.desk.ornaments.config().pillar_ledges,
                        PillarLedges::ScreenBottom
                    );
                }
                (2, 12) => {
                    assert_eq!(
                        rig.desk.ornaments.config().default_theme,
                        OrnamentTheme::Serifs
                    );
                    assert_eq!(
                        rig.scheduler.pending_depth(),
                        1,
                        "in-flight burst coalesces to depth 1"
                    );
                    assert_eq!(rig.scheduler.in_flight_depth(), 0);
                }
                (2, 13) => {
                    assert_eq!(rig.scheduler.pending_depth(), 0, "coalesced follow-up drained");
                    assert!(step.presented, "coalesced follow-up must present complete frame");
                }
                (3, 10) => {
                    assert_eq!(
                        rig.desk.ornaments.config().default_theme,
                        OrnamentTheme::Filigree
                    );
                }
                (3, 11) => {
                    assert_eq!(rig.desk.ornaments.config().default_theme, OrnamentTheme::Moss);
                    assert!(rig.desk.ornaments.config().vine_sway);
                }
                (3, 13) => {
                    assert_eq!(rig.screen, SMALL_SCREEN);
                }
                (4, 10) => {
                    assert_eq!(rig.screen, SCREEN);
                }
                (0, 8) => {
                    assert!(hidden_extra);
                    assert!(rig.desk.ornaments.quads_for_window(w_extra).is_empty());
                }
                (1, 8) => {
                    assert!(!hidden_extra);
                }
                _ => {}
            }

            if oracle_here {
                oracle_samples += rig.assert_matches_oracle(at, &what);
            }
        }
    }

    assert_eq!(rig.desk.ornaments.config(), &base_ornaments);
    assert!(oracle_samples >= 12, "oracle samples {oracle_samples}");
    assert!(peaks.windows <= MAX_ORNAMENTED_WINDOWS);
    assert!(peaks.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert!(peaks.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
    assert!(peaks.quads_total <= MAX_QUADS_TOTAL);
    assert!(peaks.quads_per_window <= MAX_QUADS_PER_WINDOW);
    assert!(peaks.scene_primitives >= 1);
    assert!(peaks.frame_logical_bytes >= (SCREEN.dx() * SCREEN.dy()) as usize * 4);
    assert!(rig.peak_pending <= 1 && rig.peak_in_flight <= 1);
    let qstats = rig.scheduler.stats();
    assert!(qstats.coalesced > 0, "coalescing exercised");
    assert!(rig.peak_pending == 1 && rig.peak_in_flight == 1);
    println!(
        "RIO_ORN_METRICS kind=sustained scenario=four_theme_lifecycle_config_fallback screen=1024x768 oracle_samples={oracle_samples} sustained_frames={} sustained_noop_frames={} peak_stats_windows={} peak_stats_bytes={} peak_grid_bytes={} peak_quads_total={} peak_quads_per_window={} shed_total_peak={} peak_scene_primitives={} peak_frame_logical_bytes={} scheduler_requested={} scheduler_coalesced={} scheduler_dropped={} scheduler_presented={} scheduler_idle={} peak_pending_depth={} peak_in_flight_depth={}",
        rig.presented_frames,
        rig.noop_frames,
        peaks.windows,
        peaks.bytes,
        peaks.grid_bytes,
        peaks.quads_total,
        peaks.quads_per_window,
        peaks.shed_total,
        peaks.scene_primitives,
        peaks.frame_logical_bytes,
        qstats.requested,
        qstats.coalesced,
        qstats.dropped,
        qstats.presented,
        qstats.idle,
        rig.peak_pending,
        rig.peak_in_flight,
    );
}

#[test]
fn idle_maturity_sway_late_ticks_and_bounded_scheduler() {
    let screen = Rectangle::from_coords(0, 0, 640, 480);
    let far = Point::new(630, 10);
    let resolved = with_orn(
        ornaments_cfg(OrnamentTheme::ByLabel, 0, 125),
        ResolvedDesktop::default(),
    );
    let (mut rig, w_moss) = SceneRig::new(resolved, screen);
    rig.desk.wm.set_geometry(w_moss, Rectangle::from_coords(50, 50, 290, 240));
    rig.desk.wm.window_mut(w_moss).unwrap().label = "garden".into();
    let w_stats = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(300, 60, 560, 260)),
        Some("stats"),
    );
    let w_serifs = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(60, 280, 300, 450)),
        Some("acme"),
    );
    let w_filigree = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(330, 280, 610, 460)),
        Some("proof"),
    );
    let ids = [w_moss, w_stats, w_serifs, w_filigree];
    for &(id, text) in &[
        (w_moss, "term% mature moss\n"),
        (w_stats, "term% mature pillars\n"),
        (w_serifs, "term% mature serifs\n"),
        (w_filigree, "term% mature filigree\n"),
    ] {
        assert!(rig.desk.apply_shell_output(id, text));
    }

    let mut peaks = Peaks::default();
    let mut shed_floor = 0u64;
    let mut now = 30_000u64;
    let initial = rig.frame_step(now, far, 0, "dwell-0 initial");
    assert!(initial.update.visual_changed, "dwell 0 should create initial art");
    assert!(initial.presented);
    rig.validate_live_state(&mut peaks, &mut shed_floor, "dwell-0 initial");

    let mut steps = 0usize;
    let mut changed_steps = 0usize;
    let mut quiet_steps = 0usize;
    while let Some(deadline) = rig.desk.next_ornament_deadline() {
        now = deadline.max(now);
        let step = rig.frame_step(now, far, 0, "mature growth");
        if step.update.visual_changed {
            assert!(step.presented);
            changed_steps += 1;
            assert_full_frame_ops(&step.ops, screen, "mature growth");
        } else {
            assert!(!step.presented);
            assert!(step.ops.is_empty());
            quiet_steps += 1;
        }
        rig.validate_live_state(&mut peaks, &mut shed_floor, "mature growth");
        steps += 1;
        assert!(steps < 2000, "four themes did not mature within 2000 deadlines");
    }
    assert_eq!(rig.desk.next_ornament_deadline(), None, "mature no-sway deadline");
    for &id in &ids {
        assert!(!rig.desk.ornaments.quads_for_window(id).is_empty());
    }
    assert!(changed_steps > 0, "growth changed frames");
    let phases = rig.presenter.phase_counts();
    let rev = rig.desk.ornament_visual_revision();
    let frames_before = rig.presenter.perf(&rig.renderer).frames;
    for probe in 1..=30u64 {
        let step = rig.frame_step(now + probe * 1000, far, 0, "post-maturity idle");
        assert!(!step.update.visual_changed);
        assert!(!step.presented);
        assert!(step.ops.is_empty());
        assert_eq!(step.phases_after, phases);
        assert_eq!(rig.desk.ornament_visual_revision(), rev);
    }
    for _ in 0..10 {
        rig.surface.log.clear();
        let before_phases = rig.presenter.phase_counts();
        rig.presenter
            .present(&mut rig.surface, &mut rig.renderer, &rig.desk, far)
            .expect("idle direct present");
        assert!(rig.surface.log.is_empty(), "idle present must emit zero surface ops");
        assert_eq!(rig.presenter.phase_counts(), before_phases, "idle present must run no phases");
    }
    assert_eq!(rig.presenter.perf(&rig.renderer).frames, frames_before);
    assert_eq!(rig.desk.next_ornament_deadline(), None);

    // Depth-one scheduler coalescing and dropped/cancel path.
    assert!(rig.desk.apply_shell_output(w_moss, "term% burst before\n"));
    let before_stats = rig.scheduler.stats();
    rig.scheduler.request();
    assert_eq!(rig.scheduler.pending_depth(), 1);
    assert_eq!(rig.scheduler.in_flight_depth(), 0);
    let _ticket = rig.scheduler.begin_frame().expect("pending burst frame");
    assert_eq!(rig.scheduler.pending_depth(), 0);
    assert_eq!(rig.scheduler.in_flight_depth(), 1);
    let mut peak_pending = 1usize;
    let mut peak_in_flight = 1usize;
    for _ in 0..1000 {
        rig.scheduler.request();
    }
    peak_pending = peak_pending.max(rig.scheduler.pending_depth());
    peak_in_flight = peak_in_flight.max(rig.scheduler.in_flight_depth());
    assert_eq!(rig.scheduler.pending_depth(), 1);
    rig.surface.log.clear();
    let phases_b = rig.presenter.phase_counts();
    rig.presenter
        .present(&mut rig.surface, &mut rig.renderer, &rig.desk, far)
        .expect("in-flight present");
    let ops = std::mem::take(&mut rig.surface.log);
    assert_full_frame_ops(&ops, screen, "in-flight present");
    let phases_a = rig.presenter.phase_counts();
    assert_eq!(phases_a.layout_phases, phases_b.layout_phases + 1);
    assert_eq!(phases_a.prepaint_phases, phases_b.prepaint_phases + 1);
    assert_eq!(phases_a.paint_phases, phases_b.paint_phases + 1);
    assert!(rig.scheduler.complete(true));
    assert_eq!(rig.scheduler.in_flight_depth(), 0);
    assert_eq!(rig.scheduler.pending_depth(), 1);
    let stats = rig.scheduler.stats();
    assert_eq!(stats.requested, before_stats.requested + 1 + 1000);
    assert_eq!(stats.coalesced, before_stats.coalesced + 999);

    assert!(rig.desk.apply_shell_output(w_moss, "term% burst follow-up\n"));
    rig.scheduler.request();
    assert_eq!(rig.scheduler.stats().coalesced, stats.coalesced + 1);
    assert_eq!(rig.scheduler.pending_depth(), 1);
    let _ticket2 = rig.scheduler.begin_frame().expect("pending follow-up");
    assert_eq!(rig.scheduler.pending_depth(), 0);
    rig.surface.log.clear();
    let pb = rig.presenter.phase_counts();
    rig.presenter
        .present(&mut rig.surface, &mut rig.renderer, &rig.desk, far)
        .expect("follow-up present");
    let ops2 = std::mem::take(&mut rig.surface.log);
    assert_full_frame_ops(&ops2, screen, "follow-up present");
    let pa = rig.presenter.phase_counts();
    assert_eq!(pa.layout_phases, pb.layout_phases + 1);
    assert!(rig.scheduler.complete(true));
    assert_eq!(rig.scheduler.pending_depth(), 0);
    assert_eq!(rig.scheduler.in_flight_depth(), 0);

    let dropped_before = rig.scheduler.stats().dropped;
    rig.scheduler.request();
    assert_eq!(rig.scheduler.pending_depth(), 1);
    assert!(rig.scheduler.cancel_pending());
    assert_eq!(rig.scheduler.pending_depth(), 0);
    assert_eq!(rig.scheduler.stats().dropped, dropped_before + 1);
    rig.surface.log.clear();
    let idle_before = rig.scheduler.stats().idle;
    assert!(rig.scheduler.begin_frame().is_none());
    assert_eq!(rig.scheduler.stats().idle, idle_before + 1);
    assert!(rig.surface.log.is_empty());
    assert_eq!(rig.scheduler.in_flight_depth(), 0);
    assert_eq!(rig.scheduler.pending_depth(), 0);

    // Late tick catch-up is bounded and never creates a deadline backlog.
    let snap_screen = Rectangle::from_coords(0, 0, 640, 480);
    let late_snaps = [
        snap(1, Rectangle::from_coords(50, 50, 290, 240), 0, "garden", false),
        snap(2, Rectangle::from_coords(300, 60, 560, 260), 1, "stats", false),
        snap(3, Rectangle::from_coords(60, 280, 300, 450), 2, "acme", false),
        snap(4, Rectangle::from_coords(330, 280, 610, 460), 3, "proof", false),
    ];
    let mut late_mgr = RioOrnamentManager::with_config(ornaments_cfg(
        OrnamentTheme::ByLabel,
        0,
        125,
    ));
    let base_t = 40_000u64;
    late_mgr.reconcile(&late_snaps, snap_screen, base_t);
    let _ = late_mgr.tick(base_t, snap_screen);
    let late_now = base_t + 10_000_000;
    let late_update = late_mgr.tick(late_now, snap_screen);
    assert!(late_update.visual_changed || late_mgr.visual_revision() > 0);
    if let Some(deadline) = late_mgr.next_deadline() {
        assert!(deadline > late_now, "late tick created past deadline {deadline} <= {late_now}");
        assert_eq!(deadline, late_now + 125, "late tick deadline is one cadence ahead");
    }
    let mut late_steps = 0usize;
    let mut late_windows = Vec::new();
    for s in &late_snaps {
        late_windows.push((s.id, s.outer));
    }
    let mut late_peaks = Peaks::default();
    let mut late_shed = 0u64;
    while let Some(deadline) = late_mgr.next_deadline() {
        let tick_at = deadline.max(late_now);
        late_mgr.tick(tick_at, snap_screen);
        validate_manager_quads(
            &late_mgr,
            &late_windows,
            snap_screen,
            &mut late_shed,
            &mut late_peaks,
            "late tick growth",
        );
        late_steps += 1;
        assert!(
            late_steps < 5000,
            "late tick maturity spiral exceeded 5000 deadlines"
        );
    }
    assert_eq!(late_mgr.next_deadline(), None, "late tick reaches bounded maturity");
    assert!(late_mgr.take_diagnostics().is_empty(), "no overflow diagnostics in bounded late catch-up");

    // Sway=true is periodically scheduled only for eligible mature moss.
    let outer = Rectangle::from_coords(60, 80, 320, 260);
    let mut moss_ctx = context(w_moss, outer, screen, OrnamentTheme::Moss);
    moss_ctx.vine_sway = true;
    let mut direct_moss = MossTheme::new(&moss_ctx).expect("moss seed");
    let mut maturity_ticks = 0usize;
    while !(direct_moss.is_mature() && direct_moss.has_eligible_sway()) {
        direct_moss.advance(125, &moss_ctx).expect("moss advance");
        maturity_ticks += 1;
        assert!(maturity_ticks < 4000, "moss never matured with eligible sway");
    }
    let mut sway_cfg = ornaments_cfg(OrnamentTheme::Moss, 0, 125);
    sway_cfg.vine_sway = true;
    let sway_resolved = with_orn(sway_cfg, ResolvedDesktop::default());
    let (mut sway_rig, sway_win) = SceneRig::new(sway_resolved, screen);
    sway_rig.desk.wm.set_geometry(sway_win, outer);
    assert!(sway_rig.desk.apply_shell_output(sway_win, "term% moss sway\n"));
    let mut sway_now = 50_000u64;
    let first = sway_rig.frame_step(sway_now, far, 0, "sway dwell 0");
    assert!(first.presented);
    assert_eq!(sway_rig.desk.next_ornament_deadline(), Some(sway_now + 125));
    for _ in 0..maturity_ticks {
        sway_now += 125;
        let step = sway_rig.frame_step(sway_now, far, 0, "sway growth");
        if step.update.visual_changed {
            assert!(step.presented);
            assert_full_frame_ops(&step.ops, screen, "sway growth");
        } else {
            assert!(!step.presented);
            assert!(step.ops.is_empty());
        }
    }
    assert!(!sway_rig.desk.ornaments.quads_for_window(sway_win).is_empty());
    assert_eq!(sway_rig.desk.next_ornament_deadline(), Some(sway_now + 125));
    let mut sway_changed = 0usize;
    let mut sway_quiet = 0usize;
    let mut sway_peaks = Peaks::default();
    let mut sway_shed = 0u64;
    for sample in 0..80 {
        let Some(deadline) = sway_rig.desk.next_ornament_deadline() else {
            panic!("eligible mature moss sway deadline disappeared at {sample}");
        };
        assert!(deadline > sway_now, "sway deadline must advance at {sample}");
        sway_now = deadline.max(sway_now);
        let step = sway_rig.frame_step(sway_now, far, 0, "sway periodic");
        if step.update.visual_changed {
            assert!(step.presented);
            assert_full_frame_ops(&step.ops, screen, "sway periodic");
            sway_changed += 1;
        } else {
            assert!(!step.presented);
            assert!(step.ops.is_empty());
            sway_quiet += 1;
        }
        sway_rig.validate_live_state(&mut sway_peaks, &mut sway_shed, "sway periodic");
        assert_eq!(
            sway_rig.desk.next_ornament_deadline(),
            Some(sway_now + 125),
            "sway deadline stays one cadence ahead at {sample}"
        );
    }
    assert!(sway_changed > 0, "sway must produce some visual changes");

    let qstats = rig.scheduler.stats();
    println!(
        "RIO_ORN_METRICS kind=idle_queue scenario=mature_sway_late_scheduler screen=640x480 mature_no_sway_steps={steps} mature_no_sway_changed={changed_steps} mature_no_sway_quiet={quiet_steps} mature_no_sway_deadlines_after=0 mature_no_sway_frames_after=0 idle_noop_frames={} idle_direct_probes=10 sway_maturity_ticks={maturity_ticks} sway_periodic_samples=80 sway_changed={sway_changed} sway_quiet={sway_quiet} late_tick_steps={late_steps} late_tick_deadline_after={} peak_pending_depth={peak_pending} peak_in_flight_depth={peak_in_flight} scheduler_requested={} scheduler_coalesced={} scheduler_dropped={} scheduler_presented={} scheduler_idle={}",
        rig.noop_frames,
        late_steps,
        qstats.requested,
        qstats.coalesced,
        qstats.dropped,
        qstats.presented,
        qstats.idle,
    );
}

#[test]
fn oversized_grid_rejected_before_allocation_without_timer_retry() {
    let screen = Rectangle::from_coords(0, 0, 2_000_000, 2_000_000);
    let huge = Rectangle::from_coords(100_000, 100_000, 1_500_000, 1_500_000);
    let huge_ctx = context(99, huge, screen, OrnamentTheme::Filigree);
    assert_eq!(
        FiligreeTheme::resource_request(&huge_ctx).unwrap_err(),
        OrnamentOverflow::GridBudget,
        "oversized Filigree grid must be rejected before allocation"
    );
    let giant = Rectangle::from_coords(i32::MIN / 2, i32::MIN / 2, i32::MAX / 2, i32::MAX / 2);
    let giant_ctx = context(98, giant, screen, OrnamentTheme::Filigree);
    assert_eq!(
        FiligreeTheme::resource_request(&giant_ctx).unwrap_err(),
        OrnamentOverflow::GridBudget,
        "overflow-scale Filigree grid must be rejected"
    );
    let max_grid = Rectangle::from_coords(0, 0, 1408, 1408);
    let max_ctx = context(
        97,
        max_grid,
        Rectangle::from_coords(0, 0, 2000, 2000),
        OrnamentTheme::Filigree,
    );
    let req = FiligreeTheme::resource_request(&max_ctx).expect("edge grid fits per-window cap");
    assert_eq!(req.grid_bytes, MAX_OCCUPANCY_GRID_BYTES);
    assert!(req.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);

    let small = Rectangle::from_coords(100, 100, 300, 300);
    let small_ctx = context(7, small, screen, OrnamentTheme::Filigree);
    let small_req = FiligreeTheme::resource_request(&small_ctx).expect("small grid request");
    let cfg = ornaments_cfg(OrnamentTheme::Filigree, 0, 125);
    let mut mgr = RioOrnamentManager::with_config(cfg);
    let snaps = [snap(7, small, 0, "plain", false), snap(99, huge, 1, "plain", false)];
    let base = 60_000u64;
    let update = mgr.reconcile(&snaps, screen, base);
    assert!(!update.visual_changed);
    let mut shed_floor = 0u64;
    let mut peaks = Peaks::default();
    let stats = mgr.resource_stats();
    check_stats_caps(stats, &mut shed_floor, "oversized reconcile");
    assert_eq!(stats.windows, 1, "only the small valid window is admitted");
    assert_eq!(stats.grid_bytes, small_req.grid_bytes);
    assert!(stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
    assert!(stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert_eq!(stats.quads, 0);
    assert_eq!(stats.shed, 1, "huge Filigree window shed before allocation");
    assert!(mgr.quads_for_window(99).is_empty());
    assert!(mgr.quads_for_window(7).is_empty());
    assert_eq!(mgr.next_deadline(), Some(base), "only small window has dwell deadline");
    let diags = mgr.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, OrnamentDiagnosticCode::GridLimit);
    assert_eq!(diags[0].window_id, Some(99));
    assert_eq!(diags[0].count, 1);
    assert!(mgr.take_diagnostics().is_empty());

    let update = mgr.tick(base, screen);
    assert!(update.visual_changed, "small valid generator emits art");
    assert!(!mgr.quads_for_window(7).is_empty());
    assert_quads_valid(mgr.quads_for_window(7), small, screen, "small valid art");
    assert!(mgr.quads_for_window(99).is_empty());
    check_stats_caps(mgr.resource_stats(), &mut shed_floor, "oversized tick");
    assert!(mgr.take_diagnostics().is_empty(), "tick must not retry or diagnose shed window");

    let mut now = base;
    let mut grow_steps = 0usize;
    while let Some(deadline) = mgr.next_deadline() {
        now = deadline.max(now);
        let update = mgr.tick(now, screen);
        if update.visual_changed {
            assert_quads_valid(mgr.quads_for_window(7), small, screen, "grow small art");
        }
        assert!(mgr.quads_for_window(99).is_empty(), "huge window stays shed");
        validate_manager_quads(
            &mgr,
            &[(7, small), (99, huge)],
            screen,
            &mut shed_floor,
            &mut peaks,
            "oversized grow",
        );
        grow_steps += 1;
        assert!(grow_steps < 500, "small filigree did not mature");
    }
    assert_eq!(mgr.next_deadline(), None, "mature small window has no deadline");
    assert!(mgr.take_diagnostics().is_empty());
    let rev = mgr.visual_revision();
    let stats_before = mgr.resource_stats();
    assert!(!mgr.tick(now + 10_000_000, screen).visual_changed, "no timer retry");
    assert_eq!(mgr.next_deadline(), None);
    assert_eq!(mgr.resource_stats(), stats_before);
    assert_eq!(mgr.visual_revision(), rev);
    assert!(mgr.take_diagnostics().is_empty(), "no diagnostics from late idle tick");
    let update = mgr.reconcile(&snaps, screen, now + 10_000_000);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(mgr.resource_stats(), stats_before);
    assert!(mgr.take_diagnostics().is_empty(), "identical reconcile does not re-diagnose");
}

#[test]
fn over_32_and_zero_quad_grid_pressure_admit_back_to_front_and_shed_only_upper() {
    // D1: zero-quad Filigree windows exhaust the aggregate grid budget before
    // any quad limit is involved.
    let zero_screen = Rectangle::from_coords(0, 0, 1800, 220);
    let zero_outer = Rectangle::from_coords(100, 80, 1508, 103);
    let zero_ctx = context(1, zero_outer, zero_screen, OrnamentTheme::Filigree);
    let zero_req = FiligreeTheme::resource_request(&zero_ctx).expect("zero-quad grid request");
    assert_eq!(zero_req.grid_bytes, 104_448);
    assert!(zero_req.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);
    let expected_accept = MAX_OCCUPANCY_GRID_BYTES_TOTAL / zero_req.grid_bytes;
    assert_eq!(expected_accept, 20);
    let n = 24u32;
    let ids: Vec<WinId> = (0..n).map(|i| 800 - i * 7).collect();
    let zero_snaps: Vec<OrnamentWindowSnapshot<'_>> = (0..n as usize)
        .map(|i| snap(ids[i], zero_outer, i as u32, "plain", false))
        .collect();
    let zero_cfg = ornaments_cfg(OrnamentTheme::Filigree, 50, 125);
    let mut zero_mgr = RioOrnamentManager::with_config(zero_cfg.clone());
    let base = 70_000u64;
    let update = zero_mgr.reconcile(&zero_snaps, zero_screen, base);
    assert!(!update.visual_changed);
    let mut shed_floor = 0u64;
    let stats = zero_mgr.resource_stats();
    check_stats_caps(stats, &mut shed_floor, "zero-quad reconcile");
    assert_eq!(stats.windows, expected_accept);
    assert_eq!(stats.grid_bytes, expected_accept * zero_req.grid_bytes);
    assert!(stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
    assert!(stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert_eq!(stats.quads, 0, "zero-quad generators exhaust grid before quad limits");
    assert_eq!(stats.shed, (n as usize - expected_accept) as u64);
    for (i, &id) in ids.iter().enumerate() {
        assert!(
            zero_mgr.quads_for_window(id).is_empty(),
            "zero-quad generator window position {i} must have no partial quads"
        );
    }
    assert_eq!(zero_mgr.next_deadline(), Some(base + 50));
    let diags = zero_mgr.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert_eq!(diags.len(), n as usize - expected_accept);
    for &id in &ids[expected_accept..] {
        assert!(diags.iter().any(|d| {
            d.code == OrnamentDiagnosticCode::GridLimit && d.window_id == Some(id) && d.count == 1
        }));
    }
    assert!(diags.iter().all(|d| d.code == OrnamentDiagnosticCode::GridLimit));
    assert!(zero_mgr.take_diagnostics().is_empty());

    let update = zero_mgr.tick(base + 50, zero_screen);
    assert!(!update.visual_changed, "zero-quad generation must not schedule a frame");
    assert_eq!(zero_mgr.next_deadline(), None, "mature zero-quad windows add no deadline");
    let stats_after_tick = zero_mgr.resource_stats();
    check_stats_caps(stats_after_tick, &mut shed_floor, "zero-quad tick");
    assert_eq!(stats_after_tick.windows, expected_accept);
    assert_eq!(stats_after_tick.quads, 0);
    assert_eq!(stats_after_tick.shed, stats.shed);
    assert!(zero_mgr.take_diagnostics().is_empty());
    assert!(!zero_mgr.tick(base + 1_000_000, zero_screen).visual_changed);
    assert_eq!(zero_mgr.resource_stats(), stats_after_tick);
    assert_eq!(zero_mgr.next_deadline(), None);
    assert!(zero_mgr.take_diagnostics().is_empty(), "no timer retry diagnostics");
    assert_eq!(
        zero_mgr.reconcile(&zero_snaps, zero_screen, base + 1_000_000),
        OrnamentUpdate::default()
    );
    assert!(zero_mgr.take_diagnostics().is_empty());
    assert_eq!(zero_mgr.resource_stats(), stats_after_tick);

    // Membership change removes the lowest accepted window: lowest upper shed
    // window revives; remaining upper pressure coalesces diagnostics.
    let remaining1: Vec<OrnamentWindowSnapshot<'_>> = (0..(n as usize - 1))
        .map(|i| snap(ids[i + 1], zero_outer, i as u32, "plain", false))
        .collect();
    let change_at = base + 1_000_001;
    let _ = zero_mgr.reconcile(&remaining1, zero_screen, change_at);
    let stats1 = zero_mgr.resource_stats();
    check_stats_caps(stats1, &mut shed_floor, "zero-quad membership 1");
    assert_eq!(stats1.windows, expected_accept);
    assert_eq!(stats1.grid_bytes, expected_accept * zero_req.grid_bytes);
    assert_eq!(stats1.quads, 0);
    assert!(stats1.shed > stats_after_tick.shed);
    assert_eq!(
        zero_mgr.next_deadline(),
        Some(change_at + 50),
        "revived window starts fresh dwell"
    );
    assert!(zero_mgr.quads_for_window(ids[expected_accept]).is_empty());
    let coalesce_tick = zero_mgr.tick(change_at + 50, zero_screen);
    assert!(!coalesce_tick.visual_changed);
    assert_eq!(zero_mgr.next_deadline(), None);

    let remaining2: Vec<OrnamentWindowSnapshot<'_>> = (0..(n as usize - 2))
        .map(|i| snap(ids[i + 2], zero_outer, i as u32, "plain", false))
        .collect();
    let _ = zero_mgr.reconcile(&remaining2, zero_screen, change_at + 51);
    check_stats_caps(zero_mgr.resource_stats(), &mut shed_floor, "zero-quad membership 2");
    let diags2 = zero_mgr.take_diagnostics();
    assert!(diags2.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    for &id in &ids[(n as usize - 2)..] {
        let diag = diags2
            .iter()
            .find(|d| d.code == OrnamentDiagnosticCode::GridLimit && d.window_id == Some(id))
            .expect("coalesced pressure diagnostic for still-shed upper window");
        assert!(diag.count >= 2, "repeated pressure must coalesce counts: {diag:?}");
    }
    assert!(diags2.iter().all(|d| d.window_id.is_some() && d.count >= 1));
    assert!(zero_mgr.take_diagnostics().is_empty());

    // Determinism: same Z/outers with different IDs gives identical resource
    // accounting and positional admission winners.
    let ids_b: Vec<WinId> = (0..n).map(|i| 1 + i).collect();
    let snaps_b: Vec<OrnamentWindowSnapshot<'_>> = (0..n as usize)
        .map(|i| snap(ids_b[i], zero_outer, i as u32, "plain", false))
        .collect();
    let mut mgr_b = RioOrnamentManager::with_config(zero_cfg);
    assert_eq!(
        mgr_b.reconcile(&snaps_b, zero_screen, base),
        OrnamentUpdate::default()
    );
    let stats_b = mgr_b.resource_stats();
    assert_eq!(stats_b.windows, expected_accept);
    assert_eq!(stats_b.bytes, stats.bytes);
    assert_eq!(stats_b.grid_bytes, stats.grid_bytes);
    assert_eq!(stats_b.shed, stats.shed);
    assert_eq!(stats_b.quads, 0);
    assert_eq!(mgr_b.next_deadline(), Some(base + 50));

    // D2: more than 32 ornament-eligible windows admit back-to-front only.
    let big_screen = Rectangle::from_coords(0, 0, 4000, 3000);
    let mut outers = Vec::with_capacity(40);
    for row in 0..5 {
        for col in 0..8 {
            let x = 100 + col * 400;
            let y = 100 + row * 300;
            outers.push(Rectangle::from_coords(x, y, x + 200, y + 150));
        }
    }
    let ids40: Vec<WinId> = (0..40u32).map(|i| 900 - i * 3).collect();
    let snaps40: Vec<OrnamentWindowSnapshot<'_>> = (0..40)
        .map(|i| snap(ids40[i], outers[i], i as u32, "plain", false))
        .collect();
    let moss_cfg = ornaments_cfg(OrnamentTheme::Moss, 0, 125);
    let mut many = RioOrnamentManager::with_config(moss_cfg.clone());
    let mut shed_floor_many = 0u64;
    let many_base = 90_000u64;
    let update = many.reconcile(&snaps40, big_screen, many_base);
    assert!(!update.visual_changed);
    let stats_many = many.resource_stats();
    check_stats_caps(stats_many, &mut shed_floor_many, "over-32 reconcile");
    assert_eq!(stats_many.windows, MAX_ORNAMENTED_WINDOWS);
    assert_eq!(stats_many.grid_bytes, 0);
    assert_eq!(stats_many.quads, 0);
    assert_eq!(stats_many.shed, 8);
    assert_eq!(many.next_deadline(), Some(many_base));
    let diags_many = many.take_diagnostics();
    assert!(diags_many.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert_eq!(diags_many.len(), 8);
    assert!(diags_many.iter().all(|d| d.code == OrnamentDiagnosticCode::WindowLimit));

    assert!(many.take_diagnostics().is_empty());

    let many_windows: Vec<(WinId, Rectangle)> =
        ids40.iter().copied().zip(outers.iter().copied()).collect();
    let mut many_peaks = Peaks::default();
    let mut many_now = many_base;
    let mut art_rounds = 0usize;
    while !(0..MAX_ORNAMENTED_WINDOWS)
        .all(|i| !many.quads_for_window(ids40[i]).is_empty())
    {
        let Some(deadline) = many.next_deadline() else {
            panic!("over-32 admitted windows did not generate art");
        };
        many_now = deadline.max(many_now);
        let _ = many.tick(many_now, big_screen);
        validate_manager_quads(
            &many,
            &many_windows,
            big_screen,
            &mut shed_floor_many,
            &mut many_peaks,
            "over-32 grow",
        );
        for (i, &id) in ids40.iter().enumerate().skip(MAX_ORNAMENTED_WINDOWS) {
            assert!(
                many.quads_for_window(id).is_empty(),
                "upper shed window position {i} must stay empty"
            );
        }
        art_rounds += 1;
        assert!(art_rounds < 100, "moss art did not appear within 100 deadlines");
    }
    let stats_art = many.resource_stats();
    assert_eq!(stats_art.windows, MAX_ORNAMENTED_WINDOWS);
    assert!(stats_art.quads > 0 && stats_art.quads <= MAX_QUADS_TOTAL);
    assert!(stats_art.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert!(many.take_diagnostics().is_empty());

    // Remove a lower accepted window: one upper window revives, lower accepted
    // art is preserved, and resource_stats remains capped.
    let before_revive: Vec<Vec<OrnamentQuad>> = (1..MAX_ORNAMENTED_WINDOWS)
        .map(|i| many.quads_for_window(ids40[i]).to_vec())
        .collect();
    let rem40: Vec<OrnamentWindowSnapshot<'_>> = (0..39)
        .map(|i| snap(ids40[i + 1], outers[i + 1], i as u32, "plain", false))
        .collect();
    let revive_at = many_now + 1;
    let update = many.reconcile(&rem40, big_screen, revive_at);
    assert!(update.visual_changed, "removed lower art must be cleared");
    let stats_revive = many.resource_stats();
    check_stats_caps(stats_revive, &mut shed_floor_many, "over-32 revive");
    assert_eq!(stats_revive.windows, MAX_ORNAMENTED_WINDOWS);
    assert!(many.quads_for_window(ids40[0]).is_empty());
    for (offset, before) in before_revive.iter().enumerate() {
        assert_eq!(
            many.quads_for_window(ids40[offset + 1]),
            before.as_slice(),
            "accepted lower window position {} must preserve art",
            offset + 1
        );
    }
    assert!(many.quads_for_window(ids40[MAX_ORNAMENTED_WINDOWS]).is_empty());
    assert_eq!(many.next_deadline(), Some(revive_at));
    let _ = many.tick(revive_at, big_screen);
    validate_manager_quads(
        &many,
        &many_windows,
        big_screen,
        &mut shed_floor_many,
        &mut many_peaks,
        "over-32 revive tick",
    );
    assert_eq!(many.resource_stats().windows, MAX_ORNAMENTED_WINDOWS);

    // Determinism independent of window IDs for the >32 admission decision.
    let ids_alt: Vec<WinId> = (0..40u32).map(|i| 1 + i * 5).collect();
    let snaps_alt: Vec<OrnamentWindowSnapshot<'_>> = (0..40)
        .map(|i| snap(ids_alt[i], outers[i], i as u32, "plain", false))
        .collect();
    let mut many_alt = RioOrnamentManager::with_config(moss_cfg.clone());
    let mut many_base_ref = RioOrnamentManager::with_config(moss_cfg.clone());
    assert_eq!(
        many_alt.reconcile(&snaps_alt, big_screen, many_base),
        OrnamentUpdate::default()
    );
    assert_eq!(
        many_base_ref.reconcile(&snaps40, big_screen, many_base),
        OrnamentUpdate::default()
    );
    assert_eq!(many_alt.resource_stats(), many_base_ref.resource_stats());
    assert_eq!(many_alt.next_deadline(), many_base_ref.next_deadline());
    let mut alt_now = many_base;
    let mut alt_rounds = 0usize;
    while !(0..MAX_ORNAMENTED_WINDOWS)
        .all(|i| !many_alt.quads_for_window(ids_alt[i]).is_empty())
    {
        let Some(deadline) = many_alt.next_deadline() else {
            panic!("alternate-ID over-32 windows did not generate art");
        };
        alt_now = deadline.max(alt_now);
        let _ = many_alt.tick(alt_now, big_screen);
        let _ = many_base_ref.tick(alt_now, big_screen);
        let sa = many_alt.resource_stats();
        let sb = many_base_ref.resource_stats();
        assert_eq!(sa.windows, MAX_ORNAMENTED_WINDOWS);
        assert_eq!(sb.windows, MAX_ORNAMENTED_WINDOWS);
        assert_eq!(sa.grid_bytes, 0);
        assert_eq!(sb.grid_bytes, 0);
        assert_eq!(sa.shed, sb.shed);
        for i in 0..MAX_ORNAMENTED_WINDOWS {
            assert_eq!(
                !many_alt.quads_for_window(ids_alt[i]).is_empty(),
                !many_base_ref.quads_for_window(ids40[i]).is_empty(),
                "positional admission differs at {i} in round {alt_rounds}"
            );
        }
        for i in MAX_ORNAMENTED_WINDOWS..40 {
            assert!(many_alt.quads_for_window(ids_alt[i]).is_empty());
            assert!(many_base_ref.quads_for_window(ids40[i]).is_empty());
        }
        alt_rounds += 1;
        assert!(alt_rounds < 100, "alternate-ID art did not appear");
    }
    let stats_alt = many_alt.resource_stats();
    assert_eq!(stats_alt.windows, MAX_ORNAMENTED_WINDOWS);
    assert_eq!(stats_alt.shed, 8);
    assert!(many_alt.quads_for_window(ids_alt[32]).is_empty());

    // Real WindowedDesktop path with >32 visible eligible windows.
    let desk_resolved = with_orn(moss_cfg, ResolvedDesktop::default());
    let prepared = prepare_style(&desk_resolved, &StdFontSource);
    let (mut desk, startup) = WindowedDesktop::with_style(SCREEN, prepared.style);
    desk.wm.set_geometry(startup, Rectangle::from_coords(40, 40, 240, 180));
    desk.wm.window_mut(startup).unwrap().label = "plain".into();
    for i in 1..34usize {
        let x = 30 + (i as i32 % 10) * 90;
        let y = 30 + (i as i32 / 10) * 160;
        let id = desk.alloc_term_window_with_label(
            Some(Rectangle::from_coords(x, y, x + 180, y + 140)),
            Some("plain"),
        );
        assert!(desk.apply_shell_output(id, "term% many\n"));
    }
    let visible = desk.wm.visible_windows();
    assert_eq!(visible.len(), 34);
    let _ = desk.sync_ornaments(120_000);
    let desk_stats = desk.ornaments.resource_stats();
    let mut shed_floor_desk = 0u64;
    check_stats_caps(desk_stats, &mut shed_floor_desk, "desktop over-32");
    assert_eq!(desk_stats.windows, MAX_ORNAMENTED_WINDOWS);
    assert!(desk.ornaments.take_diagnostics().len() <= MAX_ORNAMENT_DIAGNOSTICS);
    let _ = desk.sync_ornaments(120_001);
    assert_eq!(desk.ornaments.resource_stats().windows, MAX_ORNAMENTED_WINDOWS);
    assert!(desk.remove_window(visible[0]));
    let _ = desk.sync_ornaments(120_002);
    let after_remove = desk.ornaments.resource_stats();
    check_stats_caps(after_remove, &mut shed_floor_desk, "desktop over-32 revive");
    assert_eq!(after_remove.windows, MAX_ORNAMENTED_WINDOWS);
}


fn run_global_quad_overflow() -> (RioOrnamentManager, Vec<WinId>, Vec<usize>, Vec<OrnamentDiagnostic>, usize, usize) {
    let screen = Rectangle::from_coords(0, 0, 13_000, 700);
    let outer = Rectangle::from_coords(100, 100, 12_100, 300);
    let mut cfg = ornaments_cfg(OrnamentTheme::Pillars, 0, 250);
    cfg.pillar_ledges = PillarLedges::ScreenBottom;
    cfg.pillar_fade = PillarFade::SmoothAlpha;
    let mut mgr = RioOrnamentManager::with_config(cfg);
    let base = 80_000u64;
    let n = 18u32;
    let ids: Vec<WinId> = (0..n).map(|i| 600 - i * 3).collect();
    let snaps: Vec<OrnamentWindowSnapshot<'_>> = (0..n as usize)
        .map(|i| snap(ids[i], outer, i as u32, "plain", false))
        .collect();
    let update = mgr.reconcile(&snaps, screen, base);
    assert!(!update.visual_changed);
    let mut shed_floor = 0u64;
    let stats = mgr.resource_stats();
    check_stats_caps(stats, &mut shed_floor, "global-overflow admission");
    assert_eq!(stats.windows, n as usize, "all 18 fit before growth quad pressure");
    assert_eq!(stats.quads, 0);
    assert_eq!(stats.grid_bytes, 0);
    assert!(mgr.take_diagnostics().is_empty());

    let mut now = base;
    let mut steps = 0usize;
    let mut ever_art = vec![false; n as usize];
    let mut shed_positions: Vec<usize> = Vec::new();
    let mut max_per_window = 0usize;
    let mut max_total = 0usize;
    while let Some(deadline) = mgr.next_deadline() {
        now = deadline.max(now);
        let _ = mgr.tick(now, screen);
        for (i, &id) in ids.iter().enumerate() {
            let quads = mgr.quads_for_window(id);
            assert_quads_valid(
                quads,
                outer,
                screen,
                &format!("global-overflow step {steps} pos {i}"),
            );
            assert!(
                quads.len() <= 960,
                "pos {i} exceeded complete mature quad count at step {steps}: {}",
                quads.len()
            );
            max_per_window = max_per_window.max(quads.len());
            if !quads.is_empty() {
                ever_art[i] = true;
            }
            if ever_art[i] && quads.is_empty() && !shed_positions.contains(&i) {
                shed_positions.push(i);
            }
        }
        let stats = mgr.resource_stats();
        check_stats_caps(stats, &mut shed_floor, "global-overflow growth");
        max_total = max_total.max(stats.quads);
        steps += 1;
        assert!(steps < 400, "pillars did not mature bounded");
    }
    let final_stats = mgr.resource_stats();
    check_stats_caps(final_stats, &mut shed_floor, "global-overflow final");
    assert_eq!(mgr.next_deadline(), None);
    assert_eq!(shed_positions.len(), 1, "one global-quad overflow shed event");
    assert_eq!(final_stats.windows, 17);
    assert_eq!(final_stats.quads, 17 * 960);
    assert_eq!(max_per_window, 960);
    assert_eq!(max_total, 17 * 960);
    assert!(max_total <= MAX_QUADS_TOTAL);
    let diags = mgr.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, OrnamentDiagnosticCode::QuadLimit);
    assert_eq!(diags[0].window_id, Some(ids[shed_positions[0]]));
    assert_eq!(diags[0].count, 1);
    (mgr, ids, shed_positions, diags, max_per_window, max_total)
}

#[test]
fn low_quad_filigree_aggregate_grid_exhaustion_preserves_lower_art_and_revives() {
    let screen = Rectangle::from_coords(0, 0, 5000, 3000);
    let outer = Rectangle::from_coords(100, 100, 1000, 800);
    let ctx = context(1, outer, screen, OrnamentTheme::Filigree);
    let req = FiligreeTheme::resource_request(&ctx).expect("large under-cap grid");
    assert_eq_grid_bytes(&req);
    assert!(req.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES);
    assert!(req.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);
    let expected_accept = MAX_OCCUPANCY_GRID_BYTES_TOTAL / req.grid_bytes;
    assert_eq!(expected_accept, 5);
    let n = 6u32;
    let ids: Vec<WinId> = (0..n).map(|i| 700 - i * 11).collect();
    let snaps: Vec<OrnamentWindowSnapshot<'_>> = (0..n as usize)
        .map(|i| snap(ids[i], outer, i as u32, "plain", false))
        .collect();
    let cfg = ornaments_cfg(OrnamentTheme::Filigree, 0, 125);
    let mut mgr = RioOrnamentManager::with_config(cfg);
    let base = 100_000u64;
    assert_eq!(mgr.reconcile(&snaps, screen, base), OrnamentUpdate::default());
    let mut shed_floor = 0u64;
    let stats = mgr.resource_stats();
    check_stats_caps(stats, &mut shed_floor, "low-quad grid reconcile");
    assert_eq!(stats.windows, expected_accept);
    assert_eq!(stats.grid_bytes, expected_accept * req.grid_bytes);
    assert_eq!(stats.quads, 0, "grid budget exhausted before any generation/quads");
    assert_eq!(stats.shed, 1);
    let diags = mgr.take_diagnostics();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, OrnamentDiagnosticCode::GridLimit);
    assert_eq!(diags[0].window_id, Some(ids[5]));
    assert_eq!(diags[0].count, 1);
    assert_eq!(mgr.next_deadline(), Some(base));

    let windows: Vec<(WinId, Rectangle)> = ids.iter().map(|&id| (id, outer)).collect();
    let mut peaks = Peaks::default();
    let mut now = base;
    let mut steps = 0usize;
    let mut max_quads_per_window = 0usize;
    let mut max_quads_total = 0usize;
    while let Some(deadline) = mgr.next_deadline() {
        now = deadline.max(now);
        let _ = mgr.tick(now, screen);
        validate_manager_quads(
            &mgr,
            &windows,
            screen,
            &mut shed_floor,
            &mut peaks,
            "low-quad grid grow",
        );
        for &id in &ids[..5] {
            max_quads_per_window = max_quads_per_window.max(mgr.quads_for_window(id).len());
        }
        let stats = mgr.resource_stats();
        max_quads_total = max_quads_total.max(stats.quads);
        assert!(stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
        assert!(mgr.quads_for_window(ids[5]).is_empty());
        steps += 1;
        assert!(steps < 500, "low-quad filigree did not mature bounded");
    }
    assert_eq!(mgr.next_deadline(), None);
    for (pos, &id) in ids[..5].iter().enumerate() {
        assert!(
            !mgr.quads_for_window(id).is_empty(),
            "accepted lower window position {pos} must retain art"
        );
    }
    assert!(mgr.quads_for_window(ids[5]).is_empty());
    assert!(
        max_quads_per_window < MAX_QUADS_PER_WINDOW,
        "low-quad generators must stay below per-window quad cap: {max_quads_per_window}"
    );
    assert!(
        max_quads_total < MAX_QUADS_TOTAL,
        "low-quad grid pressure must exhaust grid before global quad cap: {max_quads_total}"
    );
    assert!(mgr.take_diagnostics().is_empty(), "no timer retry diagnostics");

    // Removing the lowest accepted window revives the shed window without
    // disturbing accepted lower-window art or exceeding any cap.
    let preserved: Vec<Vec<OrnamentQuad>> = (1..5)
        .map(|pos| mgr.quads_for_window(ids[pos]).to_vec())
        .collect();
    let remaining: Vec<OrnamentWindowSnapshot<'_>> = (0..5)
        .map(|i| snap(ids[i + 1], outer, i as u32, "plain", false))
        .collect();
    let revive_at = now + 1;
    let update = mgr.reconcile(&remaining, screen, revive_at);
    assert!(update.visual_changed, "removed lower art triggers visual change");
    assert_eq!(mgr.resource_stats().windows, expected_accept);
    assert!(mgr.quads_for_window(ids[0]).is_empty());
    for (offset, before) in preserved.iter().enumerate() {
        assert_eq!(
            mgr.quads_for_window(ids[offset + 1]),
            before.as_slice(),
            "accepted lower window position {} preserved",
            offset + 1
        );
    }
    assert!(mgr.quads_for_window(ids[5]).is_empty());
    assert_eq!(mgr.next_deadline(), Some(revive_at));
    let mut revive_steps = 0usize;
    let mut revive_now = revive_at;
    while let Some(deadline) = mgr.next_deadline() {
        revive_now = deadline.max(revive_now);
        let _ = mgr.tick(revive_now, screen);
        validate_manager_quads(
            &mgr,
            &windows,
            screen,
            &mut shed_floor,
            &mut peaks,
            "low-quad grid revive",
        );
        revive_steps += 1;
        assert!(revive_steps < 500, "revived filigree did not mature bounded");
    }
    assert_eq!(mgr.next_deadline(), None);
    assert!(!mgr.quads_for_window(ids[5]).is_empty(), "shed upper window revived and grew");
    assert_eq!(mgr.resource_stats().windows, expected_accept);
    assert!(mgr.take_diagnostics().is_empty());
    let stats_before = mgr.resource_stats();
    assert!(!mgr.tick(revive_now + 10_000_000, screen).visual_changed);
    assert_eq!(mgr.resource_stats(), stats_before);
    assert_eq!(mgr.next_deadline(), None);
    println!(
        "RIO_ORN_METRICS kind=low_quad_grid_exhaustion scenario=filigree_6x900x700 screen=5000x3000 grid_req_bytes={} accepted_windows={} grid_total_bytes={} max_quads_per_window={max_quads_per_window} max_quads_total={max_quads_total} steps={steps} revive_steps={revive_steps}",
        req.grid_bytes,
        expected_accept,
        expected_accept * req.grid_bytes,
    );
}

fn assert_eq_grid_bytes(req: &rio::ornament::ResourceRequest) {
    assert_eq!(req.grid_bytes, 378_672);
}

#[test]
fn global_quad_overflow_keeps_affected_only_caps_and_bounded_diagnostics() {
    let screen = Rectangle::from_coords(0, 0, 13_000, 700);
    let outer = Rectangle::from_coords(100, 100, 12_100, 300);
    let mut direct_ctx = context(1, outer, screen, OrnamentTheme::Pillars);
    direct_ctx.pillar_ledges = PillarLedges::ScreenBottom;
    direct_ctx.pillar_fade = PillarFade::SmoothAlpha;
    let mut direct = PillarsTheme::new(&direct_ctx).expect("pillars generator");
    direct.advance(100_000, &direct_ctx).expect("pillars advance");
    let mut direct_quads = Vec::new();
    direct.emit_quads(&direct_ctx, &mut direct_quads).expect("pillars emit");
    assert_eq!(direct_quads.len(), 960, "64 columns x 15 quads each");
    assert_quads_valid(&direct_quads, outer, screen, "direct pillars mature");

    let (mut mgr, ids, shed_positions, diags, max_per_window, max_total) =
        run_global_quad_overflow();
    assert!(
        mgr.take_diagnostics().is_empty(),
        "no timer retry diagnostics after maturity"
    );
    // Repeat with identical inputs for deterministic capped behavior.
    let (mgr2, ids2, shed_positions2, _, _, _) = run_global_quad_overflow();
    assert_eq!(ids, ids2);
    assert_eq!(shed_positions, shed_positions2);
    assert_eq!(mgr.resource_stats().windows, mgr2.resource_stats().windows);
    assert_eq!(mgr.resource_stats().bytes, mgr2.resource_stats().bytes);
    assert_eq!(mgr.resource_stats().quads, mgr2.resource_stats().quads);
    // Back-to-front admission: lower-Z positions 0..16 win and retain complete
    // 960-quad sets; the topmost Z position 17 is emptied and carries the one
    // bounded QuadLimit diagnostic.
    assert_eq!(
        shed_positions,
        vec![17],
        "lower-Z winners positions 0..16 retained; topmost Z position 17 shed"
    );
    let shed_pos = shed_positions[0];
    assert_eq!(shed_pos, 17);
    assert!(mgr.quads_for_window(ids[shed_pos]).is_empty());
    for (pos, &id) in ids.iter().enumerate() {
        let len = mgr.quads_for_window(id).len();
        if pos == shed_pos {
            assert_eq!(len, 0);
        } else {
            assert_eq!(len, 960, "unaffected lower window position {pos} retains complete art");
        }
    }
    let _ = (max_per_window, max_total, diags);
    println!(
        "RIO_ORN_METRICS kind=global_quad_overflow scenario=pillars_18x64 screen=13000x700 windows_final={} quads_final={} max_per_window={max_per_window} max_total={max_total} shed_event_code={:?} shed_event_window={:?} shed_positions={shed_positions:?}",
        mgr.resource_stats().windows,
        mgr.resource_stats().quads,
        OrnamentDiagnosticCode::QuadLimit,
        Some(ids[shed_pos]),
    );
}

#[test]
fn global_quad_overflow_spec_preserves_lower_z_winners() {
    let (mut mgr, ids, shed_positions, diags, max_per_window, max_total) =
        run_global_quad_overflow();
    assert_eq!(
        shed_positions,
        vec![17],
        "only the topmost Z position should shed under global quad overflow"
    );
    for (pos, &id) in ids.iter().take(17).enumerate() {
        assert_eq!(
            mgr.quads_for_window(id).len(),
            960,
            "lower accepted window position {pos} must retain complete art"
        );
    }
    assert!(mgr.quads_for_window(ids[17]).is_empty(), "topmost Z position 17 must be shed");
    assert_eq!(mgr.resource_stats().windows, 17);
    assert_eq!(mgr.resource_stats().quads, 17 * 960);
    assert!(mgr.resource_stats().quads <= MAX_QUADS_TOTAL);
    assert_eq!(max_per_window, 960);
    assert_eq!(max_total, 17 * 960);
    assert!(max_total <= MAX_QUADS_TOTAL);
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code, OrnamentDiagnosticCode::QuadLimit);
    assert_eq!(diags[0].window_id, Some(ids[17]));
    assert_eq!(diags[0].count, 1);
    assert_eq!(mgr.next_deadline(), None, "shed window has no timer retry deadline");
    assert!(mgr.take_diagnostics().is_empty(), "no timer retry diagnostics after maturity");
}

fn measure_theme_regeneration(
    theme: OrnamentTheme,
    label: &str,
    outer: Rectangle,
    screen: Rectangle,
) -> (Vec<u64>, usize) {
    let mut cfg = ornaments_cfg(theme, 0, 125);
    if theme == OrnamentTheme::Pillars {
        cfg.pillar_fade = PillarFade::SmoothAlpha;
    }
    let mut mgr = RioOrnamentManager::with_config(cfg);
    let base = 200_000u64;
    let snaps = [snap(1, outer, 0, label, false)];
    let _ = mgr.reconcile(&snaps, screen, base);
    let mut samples = Vec::new();
    let mut now = base;
    let mut peak_quads = 0usize;
    let mut first = true;
    let mut steps = 0usize;
    loop {
        if !first {
            let Some(deadline) = mgr.next_deadline() else { break };
            now = deadline.max(now);
        }
        first = false;
        let before_rev = mgr.visual_revision();
        let start = Instant::now();
        let _ = mgr.tick(now, screen);
        let elapsed_ns = start.elapsed().as_nanos().max(1) as u64;
        if mgr.visual_revision() != before_rev {
            samples.push(elapsed_ns);
        }
        let quads = mgr.quads_for_window(1);
        assert_quads_valid(quads, outer, screen, &format!("regen {label}"));
        peak_quads = peak_quads.max(quads.len());
        steps += 1;
        assert!(steps < 5000, "regen {label} did not mature bounded");
        if mgr.next_deadline().is_none() {
            break;
        }
    }
    assert!(!samples.is_empty(), "regen {label} produced no changed samples");
    assert!(!mgr.quads_for_window(1).is_empty(), "regen {label} lost final art");
    (samples, peak_quads)
}

#[test]
fn four_theme_growth_host_cpu_performance_and_memory_metrics() {
    let screen = SCREEN;
    let resolved = with_orn(
        ornaments_cfg(OrnamentTheme::ByLabel, 100, 125),
        ResolvedDesktop::default(),
    );
    let (mut rig, w_moss) = SceneRig::new(resolved, screen);
    rig.desk.wm.set_geometry(w_moss, Rectangle::from_coords(60, 60, 360, 260));
    rig.desk.wm.window_mut(w_moss).unwrap().label = "garden".into();
    let w_stats = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(300, 440, 620, 640)),
        Some("stats"),
    );
    let w_serifs = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(520, 70, 820, 280)),
        Some("acme"),
    );
    let w_filigree = rig.desk.alloc_term_window_with_label(
        Some(Rectangle::from_coords(600, 260, 960, 600)),
        Some("proof"),
    );
    let ids = [w_moss, w_stats, w_serifs, w_filigree];
    for &(id, text) in &[
        (w_moss, "term% perf moss\nline two\nline three\n"),
        (w_stats, "term% perf pillars\nline two\nline three\n"),
        (w_serifs, "term% perf serifs\nline two\nline three\n"),
        (w_filigree, "term% perf filigree\nline two\nline three\n"),
    ] {
        assert!(rig.desk.apply_shell_output(id, text));
    }

    let mut peaks = Peaks::default();
    let mut shed_floor = 0u64;
    let base = 100_000u64;
    let mut now = base;
    let _ = rig.frame_step(now, FAR, 0, "perf initial");
    rig.validate_live_state(&mut peaks, &mut shed_floor, "perf initial");

    let mut stages = 0usize;
    let mut changed_ticks = 0usize;
    let mut quiet_ticks = 0usize;
    while let Some(deadline) = rig.desk.next_ornament_deadline() {
        now = deadline.max(now);
        let step = rig.frame_step(now, FAR, 0, "perf growth");
        if step.update.visual_changed {
            assert!(step.presented, "changed growth tick must present one frame");
            changed_ticks += 1;
        } else {
            assert!(!step.presented);
            assert!(step.ops.is_empty());
            quiet_ticks += 1;
        }
        rig.validate_live_state(&mut peaks, &mut shed_floor, "perf growth");
        stages += 1;
        assert!(stages < 2000, "four themes did not mature bounded");
    }
    assert_eq!(rig.desk.next_ornament_deadline(), None);
    for &id in &ids {
        let quads = rig.desk.ornaments.quads_for_window(id);
        assert!(!quads.is_empty(), "mature window {id} has art");
        assert_quads_valid(quads, rig.desk.wm.window(id).unwrap().rect, screen, "perf mature");
    }
    let post_frames_before = rig.presented_frames;
    let post_phases = rig.presenter.phase_counts();
    let post_rev = rig.desk.ornament_visual_revision();
    for probe in 1..=10u64 {
        let step = rig.frame_step(now + probe * 1000, FAR, 0, "perf post-maturity idle");
        assert!(!step.update.visual_changed);
        assert!(!step.presented);
        assert!(step.ops.is_empty());
        assert_eq!(step.phases_after, post_phases);
    }
    for _ in 0..10 {
        rig.surface.log.clear();
        let before = rig.presenter.phase_counts();
        rig.presenter
            .present(&mut rig.surface, &mut rig.renderer, &rig.desk, FAR)
            .expect("perf idle direct present");
        assert!(rig.surface.log.is_empty());
        assert_eq!(rig.presenter.phase_counts(), before);
    }
    assert_eq!(rig.presented_frames, post_frames_before);
    assert_eq!(rig.desk.ornament_visual_revision(), post_rev);
    assert_eq!(rig.desk.next_ornament_deadline(), None);

    let tick_samples = rig.tick_ns.clone();
    let frame_samples = rig.frame_ns.clone();
    assert!(tick_samples.len() >= 20);
    assert!(frame_samples.len() >= 10);
    let tick_p50 = percentile_us(&tick_samples, 50, 100);
    let tick_p95 = percentile_us(&tick_samples, 95, 100);
    let tick_p99 = percentile_us(&tick_samples, 99, 100);
    let tick_min = *tick_samples.iter().min().unwrap() as f64 / 1000.0;
    let tick_max = *tick_samples.iter().max().unwrap() as f64 / 1000.0;
    let frame_p50 = percentile_us(&frame_samples, 50, 100);
    let frame_p95 = percentile_us(&frame_samples, 95, 100);
    let frame_p99 = percentile_us(&frame_samples, 99, 100);
    let frame_min = *frame_samples.iter().min().unwrap() as f64 / 1000.0;
    let frame_max = *frame_samples.iter().max().unwrap() as f64 / 1000.0;

    let regen_outer = Rectangle::from_coords(120, 100, 380, 300);
    let mut regen_all = Vec::new();
    let mut regen_peak = 0usize;
    let regen_themes = [
        (OrnamentTheme::Moss, "garden"),
        (OrnamentTheme::Pillars, "stats"),
        (OrnamentTheme::Serifs, "acme"),
        (OrnamentTheme::Filigree, "proof"),
    ];
    let mut regen_lines = Vec::new();
    for (theme, label) in regen_themes {
        let (samples, peak) =
            measure_theme_regeneration(theme, label, regen_outer, screen);
        assert!(samples.len() >= 5, "regen samples for {label}");
        assert!(peak <= MAX_QUADS_PER_WINDOW);
        regen_peak = regen_peak.max(peak);
        let line = format!(
            "RIO_ORN_METRICS kind=raster_theme scenario=four_theme_single_window_changed theme={} label={label} samples={} p50_us={:.1} p95_us={:.1} p99_us={:.1} peak_quads_per_window={peak}",
            theme.as_str(),
            samples.len(),
            percentile_us(&samples, 50, 100),
            percentile_us(&samples, 95, 100),
            percentile_us(&samples, 99, 100),
        );
        regen_lines.push(line);
        regen_all.extend(samples);
    }
    let regen_p50 = percentile_us(&regen_all, 50, 100);
    let regen_p95 = percentile_us(&regen_all, 95, 100);
    let regen_p99 = percentile_us(&regen_all, 99, 100);
    let screen_img_len = rig.presenter.screen_image().len();
    let w = screen.dx().max(0) as usize;
    let h = screen.dy().max(0) as usize;
    assert_eq!(screen_img_len, 60 + w * h * 4);
    let frame_logical = frame_logical_bytes(screen);
    assert_eq!(peaks.frame_logical_bytes, frame_logical);
    let qstats = rig.scheduler.stats();
    assert!(peaks.quads_per_window <= MAX_QUADS_PER_WINDOW);
    assert!(peaks.quads_total <= MAX_QUADS_TOTAL);
    assert!(peaks.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert!(peaks.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
    assert!(peaks.windows <= MAX_ORNAMENTED_WINDOWS);
    assert!(rig.peak_pending <= 1 && rig.peak_in_flight <= 1);

    println!(
        "RIO_ORN_METRICS scenario=four_theme_growth screen=1024x768 backend=host_cpu_full_scene_soft_surface {} stages={stages} changed_ticks={changed_ticks} quiet_ticks={quiet_ticks} changed_frames={}",
        machine_line(),
        rig.presented_frames,
    );
    println!(
        "RIO_ORN_METRICS kind=tick scenario=four_theme_growth screen=1024x768 samples={} p50_us={tick_p50:.1} p95_us={tick_p95:.1} p99_us={tick_p99:.1} min_us={tick_min:.1} max_us={tick_max:.1}",
        tick_samples.len(),
    );
    for line in &regen_lines {
        println!("{line}");
    }
    println!(
        "RIO_ORN_METRICS kind=raster_regen scenario=four_theme_single_window_changed samples={} p50_us={regen_p50:.1} p95_us={regen_p95:.1} p99_us={regen_p99:.1} peak_quads_per_window={regen_peak}",
        regen_all.len(),
    );
    println!(
        "RIO_ORN_METRICS kind=cpu_full_frame scenario=four_theme_growth screen=1024x768 backend=host_cpu_full_scene_soft_surface samples={} p50_us={frame_p50:.1} p95_us={frame_p95:.1} p99_us={frame_p99:.1} min_us={frame_min:.1} max_us={frame_max:.1}",
        frame_samples.len(),
    );
    println!(
        "RIO_ORN_METRICS kind=resources scenario=four_theme_growth screen=1024x768 peak_stats_windows={} peak_stats_bytes={} peak_grid_bytes={} peak_quads_per_window={} peak_quads_total={} peak_frame_logical_bytes={frame_logical} public_screen_image_bytes={screen_img_len} shed_total_peak={}",
        peaks.windows,
        peaks.bytes,
        peaks.grid_bytes,
        peaks.quads_per_window,
        peaks.quads_total,
        peaks.shed_total,
    );
    println!(
        "RIO_ORN_METRICS kind=idle scenario=four_theme_growth screen=1024x768 post_maturity_ornament_deadlines=0 post_maturity_frames=0 post_maturity_idle_probes=10 noop_frames={} quiet_ticks={quiet_ticks} scheduler_requested={} scheduler_coalesced={} scheduler_dropped={} scheduler_presented={} scheduler_idle={} peak_pending_depth={} peak_in_flight_depth={}",
        rig.noop_frames,
        qstats.requested,
        qstats.coalesced,
        qstats.dropped,
        qstats.presented,
        qstats.idle,
        rig.peak_pending,
        rig.peak_in_flight,
    );
}
