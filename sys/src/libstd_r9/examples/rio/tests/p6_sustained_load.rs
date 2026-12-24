//! P6 sustained-load, memory-bound, and host frame-time evidence for rio's
//! production software full-scene presenter (`FullScenePresenter` + `SoftSurface`).
//!
//! Test classification: host mock only (synthetic desktop, in-memory software
//! surface, from-scratch software oracle). Physical V3D/Mali/VOP2 hardware gates
//! remain pending; no hardware success is claimed here.

use std::io;
use std::time::Instant;

use guitools::pixel::Image;
use guitools::pixel::Rgba as Px;
use r9_desktop_config::{Palette, Preset, ResolvedDesktop, Rgba, ShadowSpec};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{BUTTON_3, MouseEvent};
use rio::desktop::{
    DesktopAction, DragMode, FullScenePresenter, GuiMode, SceneRenderer, SoftSurface, SurfaceOp,
    WindowedDesktop, prepare_style,
};
use rio::frame_phases::{FramePhase, PhaseCounts, PhaseEntry};
use rio::wallpaper::FsAssets;
use rio::window::WinId;

const BASE: Rectangle = Rectangle::from_coords(0, 0, 512, 384);
const SHRUNK: Rectangle = Rectangle::from_coords(0, 0, 448, 336);
const CYCLES: usize = 10;
const STEPS: usize = 12;
const SCHEDULED_EXPECTED: usize = CYCLES * STEPS;

fn mouse(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec, resized: false }
}

fn shadowed() -> ResolvedDesktop {
    ResolvedDesktop {
        shadow: Some(ShadowSpec {
            offset_x: 6,
            offset_y: 6,
            radius: 4,
            spread: 2,
            color: Rgba { r: 0, g: 0, b: 0, a: 90 },
        }),
        opacity_focused: 92,
        opacity_unfocused: 80,
        ..ResolvedDesktop::default()
    }
}

fn dark() -> ResolvedDesktop {
    ResolvedDesktop {
        palette: Palette::preset(Preset::Dark),
        window_corner_radius: 16,
        ..ResolvedDesktop::default()
    }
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

struct OracleLive {
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    surface: SoftSurface,
    presenter: FullScenePresenter,
    resolved: ResolvedDesktop,
    screen: Rectangle,
}

impl OracleLive {
    fn new(resolved: ResolvedDesktop) -> (Self, WinId) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        let (desk, startup) = WindowedDesktop::with_style(BASE, prepared.style);
        let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        let live = Self {
            desk,
            renderer,
            surface: SoftSurface::new(BASE),
            presenter: FullScenePresenter::new(GuiMode::Composite),
            resolved,
            screen: BASE,
        };
        (live, startup)
    }

    fn present(&mut self, at: Point) -> io::Result<Vec<SurfaceOp>> {
        self.surface.log.clear();
        self.presenter.present(&mut self.surface, &mut self.renderer, &self.desk, at)?;
        Ok(std::mem::take(&mut self.surface.log))
    }

    fn full(&self, at: Point) -> SoftSurface {
        let mut oracle = SoftSurface::new(self.screen);
        for (&id, term) in &self.desk.terms {
            if term.gui_active
                && let (Some(img), Some(publish)) =
                    (self.surface.gui_image(id), self.desk.geometry(id).and_then(|g| g.publish()))
            {
                oracle.set_gui(id, publish, img.clone());
            }
        }
        let prepared = prepare_style(&self.resolved, &StdFontSource);
        let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &self.desk.style.theme);
        FullScenePresenter::new(GuiMode::Composite)
            .present(&mut oracle, &mut renderer, &self.desk, at)
            .expect("from-scratch oracle present");
        oracle
    }

    fn assert_matches_oracle(&self, at: Point, what: &str) {
        let oracle = self.full(at);
        assert_images_equal(&self.surface.screen, &oracle.screen, &format!("{what} screen"));
        assert_images_equal(&self.surface.retained, &oracle.retained, &format!("{what} retained"));
    }

    fn set_style(&mut self, resolved: ResolvedDesktop) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        self.desk.set_style(prepared.style);
        self.renderer.set_font(prepared.font);
        self.resolved = resolved;
    }

    fn republish_live_gui(&mut self, seed: u32) {
        let screen = self.screen;
        let gui: Vec<(WinId, Rectangle)> = self
            .desk
            .terms
            .iter()
            .filter(|(_, term)| term.gui_active)
            .filter_map(|(&id, _)| {
                let publish = self.desk.geometry(id).and_then(|g| g.publish())?;
                Some((id, publish))
            })
            .collect();
        for (id, publish) in gui {
            let img = texture(publish, seed ^ id.wrapping_mul(31) ^ screen.dx() as u32);
            self.surface.set_gui(id, publish, img);
        }
    }

    fn resize_screen(&mut self, screen: Rectangle, seed: u32) {
        self.desk.resize_screen(screen);
        self.screen = screen;
        self.surface = SoftSurface::new(screen);
        self.republish_live_gui(seed);
    }

    fn assert_idle(&mut self, at: Point, what: &str) -> PhaseCounts {
        let before = self.presenter.phase_counts();
        let log = self.present(at).expect("idle present");
        assert_eq!(self.presenter.phase_counts(), before, "{what}: idle must not run phases");
        assert!(
            log.iter().all(|op| !matches!(
                op,
                SurfaceOp::Upload { .. }
                    | SurfaceOp::Gui { .. }
                    | SurfaceOp::Show(_)
                    | SurfaceOp::Pointer(_)
            )),
            "{what}: idle must not emit surface ops: {log:?}"
        );
        before
    }

    fn assert_scheduled_log(&self, log: &[SurfaceOp], what: &str) -> (usize, usize) {
        let uploads: Vec<(Rectangle, bool)> = log
            .iter()
            .filter_map(|op| match op {
                SurfaceOp::Upload { rect, blend } => Some((*rect, *blend)),
                _ => None,
            })
            .collect();
        let guis: Vec<(WinId, Rectangle, u8)> = log
            .iter()
            .filter_map(|op| match op {
                SurfaceOp::Gui { win, rect, opacity } => Some((*win, *rect, *opacity)),
                _ => None,
            })
            .collect();
        let shows: Vec<Rectangle> = log
            .iter()
            .filter_map(|op| match op {
                SurfaceOp::Show(rect) => Some(*rect),
                _ => None,
            })
            .collect();
        let pointer_count = log.iter().filter(|op| matches!(op, SurfaceOp::Pointer(_))).count();
        assert!(!uploads.is_empty(), "{what}: scheduled frame must upload complete frame: {log:?}");
        assert!(
            uploads.iter().any(|(rect, blend)| *rect == self.screen && !*blend),
            "{what}: missing complete opaque base upload: {uploads:?}"
        );
        assert!(
            uploads.iter().all(|(rect, _)| *rect == self.screen),
            "{what}: partial upload in {uploads:?}"
        );
        assert_eq_screen_sized(&guis, self.screen, what);
        assert_eq!(shows, vec![self.screen], "{what}: exactly one complete show/flip");
        assert_eq!(pointer_count, 1, "{what}: pointer drawn once after complete show");
        assert!(
            log.iter().all(|op| !matches!(
                op,
                SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) if *rect != self.screen
            )),
            "{what}: partial upload/show op present in {log:?}"
        );
        let paint_primitives = uploads.len() + guis.len() + pointer_count;
        (uploads.len(), paint_primitives)
    }

    fn assert_frame_images_bounded(&self, what: &str) -> usize {
        let w = self.screen.dx() as u32;
        let h = self.screen.dy() as u32;
        let screen_image = self.presenter.screen_image();
        assert_eq!(screen_image.len(), 60 + (w * h * 4) as usize, "{what}: screen_image size");
        assert_eq!((self.surface.screen.width, self.surface.screen.height), (w, h));
        assert_eq!((self.surface.retained.width, self.surface.retained.height), (w, h));
        assert_eq!(self.surface.screen.pixels.len(), (w * h) as usize);
        assert_eq!(self.surface.retained.pixels.len(), (w * h) as usize);
        // base (in screen_image) + hidden layer + visible screen + retained frame.
        screen_image.len() + 3 * (w * h) as usize * std::mem::size_of::<Px>()
    }
}

fn assert_eq_screen_sized(guis: &[(WinId, Rectangle, u8)], screen: Rectangle, what: &str) {
    for (_, rect, opacity) in guis {
        assert!(*opacity <= 100, "{what}: invalid GUI opacity {opacity}");
        assert!(
            screen.contains_rect(*rect) || screen.intersect(*rect) == Some(*rect),
            "{what}: GUI draw {rect:?} outside screen {screen:?}"
        );
    }
}

fn percentile_us(sorted: &[u64], numerator: usize, denominator: usize) -> f64 {
    let rank = (sorted.len() * numerator).div_ceil(denominator).clamp(1, sorted.len());
    sorted[rank - 1] as f64 / 1000.0
}

fn window_rect(screen: Rectangle, slot: usize, cycle: usize, step: usize) -> Rectangle {
    let dx = screen.dx();
    let dy = screen.dy();
    let jitter_x = ((cycle * 17 + step * 7) % 29) as i32;
    let jitter_y = ((cycle * 11 + step * 5) % 23) as i32;
    match slot {
        0 => Rectangle::from_coords(
            16 + jitter_x,
            14 + jitter_y,
            (dx / 2 + 20).max(16 + jitter_x + 140),
            dy / 2 + 20,
        ),
        _ => Rectangle::from_coords(
            dx / 4 + jitter_x,
            dy / 4 + jitter_y,
            (dx - 28).max(dx / 4 + jitter_x + 140),
            (dy - 28).max(dy / 4 + jitter_y + 100),
        ),
    }
}

fn gui_rect(screen: Rectangle, cycle: usize) -> Rectangle {
    let dx = screen.dx();
    let dy = screen.dy();
    let left = ((dx * 3) / 5).max(220) - 18 + ((cycle * 7) % 21) as i32;
    let top = 22 + ((cycle * 5) % 25) as i32;
    Rectangle::from_coords(left.min(dx - 150), top, dx - 12, (top + 190).min(dy - 12))
}

#[test]
fn sustained_software_full_scene_matches_oracle_and_reports_metrics() {
    let (mut live, startup) = OracleLive::new(shadowed());
    live.desk.wm.set_geometry(startup, window_rect(live.screen, 0, 0, 0));
    let initial = "term% p6 software sustained\n".repeat(6);
    live.desk.apply_shell_output(startup, &initial);

    let term2 = live.desk.alloc_term_window(Some(window_rect(live.screen, 1, 0, 0)));
    live.desk.apply_shell_output(term2, "term% second overlapping window\nline two\nline three\n");

    let mut gui = Some(live.desk.alloc_term_window(Some(gui_rect(live.screen, 0))));
    if let Some(id) = gui {
        live.desk.terms.get_mut(&id).expect("gui term").gui_active = true;
        let publish = live.desk.geometry(id).and_then(|g| g.publish()).expect("gui publish");
        live.surface.set_gui(id, publish, texture(publish, 3));
    }

    let mut at = Point::new(4, live.screen.max.y - 4);
    let mut msec = 1u32;
    let mut times_us = Vec::with_capacity(SCHEDULED_EXPECTED);
    let mut scheduled_frames = 0usize;
    let mut idle_frames = 0usize;
    let mut oracle_samples = 0usize;
    let mut peak_logical_bytes = 0usize;
    let mut peak_scene_primitives = 0usize;
    let mut total_upload_ops = 0u64;
    let mut pointer_only_frames = 0usize;
    let mut resize_frames = 0usize;
    let mut gui_full_updates = 0usize;
    let mut menu_frames = 0usize;
    let mut sweep_frames = 0usize;

    for cycle in 0..CYCLES {
        for step in 0..STEPS {
            let mut expect_pointer_only = false;
            match step {
                0 => {
                    let target = if cycle % 2 == 0 { startup } else { term2 };
                    let line = format!(
                        "\x1b[38;2;{};{};{}mterm% p6 c{cycle}s{step} alpha beta gamma delta {cycle}\x1b[0m\n",
                        (cycle * 37 + step * 11) % 255,
                        (cycle * 23 + 40) % 255,
                        (cycle * 53 + 80) % 255,
                    );
                    assert!(live.desk.apply_shell_output(target, &line), "terminal update");
                }
                1 => {
                    let w = live.screen.dx();
                    let h = live.screen.dy();
                    let next = Point::new(
                        6 + ((cycle as i32 * 43 + step as i32 * 17) % (w - 12).max(1)),
                        6 + ((cycle as i32 * 29 + step as i32 * 13) % (h - 12).max(1)),
                    );
                    at = if next == at { Point::new(next.x + 1, next.y) } else { next };
                    expect_pointer_only = true;
                }
                2 => {
                    let target = if cycle % 2 == 0 { startup } else { term2 };
                    live.desk.wm.focus_and_raise(target);
                }
                3 => {
                    let gui_live = gui.filter(|&id| {
                        live.desk.terms.get(&id).is_some_and(|term| term.gui_active)
                    });
                    if let Some(id) = gui_live {
                        let publish =
                            live.desk.geometry(id).and_then(|g| g.publish()).expect("publish");
                        live.surface.set_gui(
                            id,
                            publish,
                            texture(publish, 11 + cycle as u32 * 3 + step as u32),
                        );
                        live.presenter.invalidate(publish);
                        gui_full_updates += 1;
                    } else if let Some(id) = gui {
                        assert!(live.desk.apply_shell_output(
                            id,
                            &format!("term% inactive gui {cycle}\n")
                        ));
                    } else {
                        assert!(live.desk.apply_shell_output(
                            term2,
                            &format!("term% fallback text {cycle}\n")
                        ));
                    }
                }
                4 => {
                    let target = if cycle % 2 == 0 { term2 } else { startup };
                    let target_rect =
                        window_rect(live.screen, if target == term2 { 1 } else { 0 }, cycle, step);
                    live.desk.wm.set_geometry(target, target_rect);
                }
                5 => {
                    let click = Point::new(live.screen.max.x - 5, live.screen.max.y - 5);
                    at = click;
                    let (_, dirty) =
                        live.desk.handle_mouse(mouse(click.x, click.y, BUTTON_3, msec));
                    msec += 1;
                    assert!(dirty, "menu open dirty");
                    assert!(live.desk.menu.is_some(), "menu open");
                    menu_frames += 1;
                }
                6 => {
                    let menu = live.desk.menu.as_ref().expect("menu retained");
                    let idx = if menu.hovered == Some(1) { 0 } else { 1 };
                    let item = menu.layout().item_rect(idx);
                    let hover = Point::new(item.min.x + 4, item.min.y + 4);
                    at = hover;
                    let (_, dirty) =
                        live.desk.handle_mouse(mouse(hover.x, hover.y, BUTTON_3, msec));
                    msec += 1;
                    assert!(dirty, "menu hover dirty");
                    assert!(live.desk.menu.is_some(), "menu retained while hovering");
                }
                7 => {
                    let (action, dirty) = live.desk.handle_rune('\x1b');
                    assert_eq!(action, DesktopAction::None);
                    assert!(dirty, "menu close dirty");
                    assert!(live.desk.menu.is_none(), "menu closed");
                    let _ = live.desk.handle_mouse(mouse(at.x, at.y, 0, msec));
                    msec += 1;
                    assert_eq!(live.desk.prev_buttons, 0, "menu button released");
                }
                8 => {
                    let x0 = 12 + ((cycle * 19) % 70) as i32;
                    let y0 = 12 + ((cycle * 13) % 45) as i32;
                    let x1 = (x0 + 120).min(live.screen.max.x - 8);
                    let y1 = (y0 + 90).min(live.screen.max.y - 8);
                    live.desk.drag = DragMode::SweepNew {
                        start: Some(Point::new(x0, y0)),
                        current: Point::new(x1, y1),
                        button: BUTTON_3,
                    };
                    assert!(live.desk.sweep_outline().is_some());
                    sweep_frames += 1;
                }
                9 => {
                    live.desk.drag = DragMode::None;
                    assert!(live.desk.sweep_outline().is_none());
                }
                10 => match cycle {
                    0 => live.presenter.invalidate_all(),
                    1 => live.set_style(dark()),
                    2 => {
                        if let Some(id) = gui {
                            live.desk.terms.get_mut(&id).expect("gui term").gui_active = false;
                            assert!(live.desk.apply_shell_output(id, "term% gui client exited\n"));
                        }
                    }
                    3 => {
                        if let Some(id) = gui {
                            assert!(live.desk.remove_window(id));
                            gui = None;
                        }
                    }
                    4 => {
                        let id = live.desk.alloc_term_window(Some(gui_rect(live.screen, cycle)));
                        live.desk.terms.get_mut(&id).expect("new gui").gui_active = true;
                        let publish = live
                            .desk
                            .geometry(id)
                            .and_then(|g| g.publish())
                            .expect("new gui publish");
                        live.surface.set_gui(
                            id,
                            publish,
                            texture(publish, 101 + cycle as u32),
                        );
                        gui = Some(id);
                        gui_full_updates += 1;
                    }
                    5 => live.presenter.invalidate_all(),
                    6 => live.set_style(ResolvedDesktop::default()),
                    7 => live.presenter.invalidate_all(),
                    8 => live.set_style(shadowed()),
                    9 => live.presenter.invalidate_all(),
                    _ => unreachable!(),
                },
                11 => {
                    if cycle == 4 {
                        live.resize_screen(SHRUNK, 31);
                        resize_frames += 1;
                    } else if cycle == 8 {
                        live.resize_screen(BASE, 47);
                        resize_frames += 1;
                    } else {
                        let target = if cycle % 2 == 0 { startup } else { term2 };
                        let slot = if target == term2 { 1 } else { 0 };
                        let mut rect = window_rect(live.screen, slot, cycle, step);
                        if live.desk.wm.window(target).is_some_and(|w| w.rect == rect) {
                            rect = Rectangle::from_coords(
                                rect.min.x + 5,
                                rect.min.y + 4,
                                rect.max.x + 5,
                                rect.max.y + 4,
                            );
                        }
                        live.desk.wm.set_geometry(target, rect);
                    }
                }
                _ => unreachable!(),
            }

            let sample = scheduled_frames % 4 == 0
                || matches!(step, 5 | 10)
                || (step == 11 && matches!(cycle, 4 | 8));
            let before_counts = live.presenter.phase_counts();
            let before_perf = live.presenter.perf(&live.renderer);
            let start = Instant::now();
            let log = live.present(at).expect("scheduled present");
            let elapsed_us = start.elapsed().as_nanos().max(1) as u64;
            times_us.push(elapsed_us);
            let after_counts = live.presenter.phase_counts();
            let after_perf = live.presenter.perf(&live.renderer);
            let what = format!("software cycle {cycle} step {step}");

            assert_eq!(
                after_counts,
                PhaseCounts {
                    layout_phases: before_counts.layout_phases + 1,
                    prepaint_phases: before_counts.prepaint_phases + 1,
                    paint_phases: before_counts.paint_phases + 1,
                },
                "{what}: every scheduled frame runs Layout -> Prepaint -> Paint once"
            );
            assert_eq!(
                after_counts,
                PhaseCounts {
                    layout_phases: scheduled_frames as u64 + 1,
                    prepaint_phases: scheduled_frames as u64 + 1,
                    paint_phases: scheduled_frames as u64 + 1,
                },
                "{what}: phase counts equal scheduled frames"
            );
            scheduled_frames += 1;
            let last_phase = live.presenter.phase_log().last().copied();
            assert_eq!(
                last_phase,
                Some(PhaseEntry {
                    sequence: scheduled_frames as u64,
                    phase: FramePhase::Paint,
                }),
                "{what}: phase log records the scheduled sequence"
            );
            if expect_pointer_only {
                assert_eq!(after_perf.frames, before_perf.frames, "{what}: pointer-only not scene frame");
                assert_eq!(
                    after_perf.cursor_moves,
                    before_perf.cursor_moves + 1,
                    "{what}: pointer-only cursor move count"
                );
                pointer_only_frames += 1;
            } else {
                assert_eq!(after_perf.frames, before_perf.frames + 1, "{what}: scene frame count");
            }
            assert_eq!(after_perf.partial_uploads, 0, "{what}: no partial uploads");

            let (uploads, paint_primitives) = live.assert_scheduled_log(&log, &what);
            total_upload_ops += uploads as u64;
            peak_scene_primitives = peak_scene_primitives.max(paint_primitives);
            let logical = live.assert_frame_images_bounded(&what);
            peak_logical_bytes = peak_logical_bytes.max(logical);

            if sample {
                live.assert_matches_oracle(at, &what);
                oracle_samples += 1;
            }
        }

        let idle_before = live.assert_idle(at, &format!("software cycle {cycle} idle"));
        assert_eq!(
            live.presenter.phase_counts(),
            idle_before,
            "idle check leaves phase counts"
        );
        idle_frames += 1;
    }

    assert_eq!(scheduled_frames, SCHEDULED_EXPECTED);
    assert_eq!(
        live.presenter.phase_counts(),
        PhaseCounts {
            layout_phases: SCHEDULED_EXPECTED as u64,
            prepaint_phases: SCHEDULED_EXPECTED as u64,
            paint_phases: SCHEDULED_EXPECTED as u64,
        }
    );
    let phase_log = live.presenter.phase_log();
    assert_eq!(phase_log.len(), SCHEDULED_EXPECTED * 3, "under bounded log cap");
    for (i, entry) in phase_log.iter().enumerate() {
        let sequence = (i / 3 + 1) as u64;
        let phase = match i % 3 {
            0 => FramePhase::Layout,
            1 => FramePhase::Prepaint,
            _ => FramePhase::Paint,
        };
        assert_eq!(*entry, PhaseEntry { sequence, phase }, "phase log order at {i}");
    }
    let perf = live.presenter.perf(&live.renderer);
    assert_eq!(perf.partial_uploads, 0);
    assert_eq!(perf.full_uploads, total_upload_ops, "full upload count matches surface ops");
    assert_eq!(perf.frames, (scheduled_frames - pointer_only_frames) as u64);
    assert_eq!(perf.cursor_moves, pointer_only_frames as u64);
    assert_eq!(idle_frames, CYCLES);
    assert_eq!(resize_frames, 2);
    assert_eq!(menu_frames, CYCLES);
    assert_eq!(sweep_frames, CYCLES);
    assert!(gui_full_updates >= 8, "GUI texture updates exercised: {gui_full_updates}");
    assert!(oracle_samples >= 20, "sampled oracle comparisons: {oracle_samples}");
    assert!(peak_scene_primitives <= 16, "bounded paint plan primitives: {peak_scene_primitives}");
    let max_pixels = (BASE.dx() * BASE.dy()) as usize;
    let max_logical = 4 * max_pixels * std::mem::size_of::<Px>() + 60;
    assert!(
        peak_logical_bytes <= max_logical,
        "frame image logical bytes grew: peak {peak_logical_bytes} max {max_logical}"
    );

    let mut sorted = times_us.clone();
    sorted.sort_unstable();
    let p50 = percentile_us(&sorted, 50, 100);
    let p95 = percentile_us(&sorted, 95, 100);
    let p99 = percentile_us(&sorted, 99, 100);
    println!(
        "RIO_P6_METRICS backend=software_full_scene samples={scheduled_frames} p50_us={p50:.1} p95_us={p95:.1} p99_us={p99:.1} peak_logical_bytes={peak_logical_bytes} peak_pending_uploads=0 peak_scene_primitives={peak_scene_primitives} peak_pending_upload_bytes=0 idle_frames={idle_frames} oracle_samples={oracle_samples} resize_frames={resize_frames} gui_updates={gui_full_updates}"
    );
}
