//! Full-frame oracle harness and production `FullScenePresenter` contract for rio desktop state.
//!
//! Test classification:
//! - host mock: all scenarios and contract checks below use the in-memory `SoftSurface`;
//! - device-packet oracle: existing `tests/redraw.rs` / `tests/premultiply.rs` (not duplicated here);
//! - physical-hardware gate: pending for V3D/Mali/VOP2; no hardware result is claimed here.

use std::io;
use std::rc::Rc;

use guitools::pixel::Image;
use guitools::pixel::Rgba as Px;
use r9_desktop_config::{Palette, Preset, ResolvedDesktop, Rgba, ShadowSpec, decode, resolve};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_gpui::{FrameScheduler, Scene, SoftwareSurface as GpuiSurface, WindowRenderPath};
use rio::desktop::{
    FullScenePresenter, GuiMode, SceneRenderer, SoftSurface, SurfaceOp, WindowedDesktop,
    prepare_style,
};
use rio::frame_phases::{FramePhase, PhaseCounts, PhaseEntry};
use rio::gpui_compositor::{RioPresenterState, RioScenePresenter};
use rio::wallpaper::FsAssets;
use rio::windev::{CURSOR_BYTES, WinCursor};
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 1024, 768);
const FAR: Point = Point::new(1010, 5);
const EXAMPLE: &[u8] =
    include_bytes!("../../../../lib/r9-desktop-config/fixtures/example-dark.cfg");

fn mouse(x: i32, y: i32, buttons: i32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec: 1, resized: false }
}

fn click(desk: &mut WindowedDesktop, x: i32, y: i32) {
    desk.handle_mouse(mouse(x, y, 1));
    desk.handle_mouse(mouse(x, y, 0));
}

fn classic() -> ResolvedDesktop {
    ResolvedDesktop::default()
}

fn example() -> ResolvedDesktop {
    let mut resolved = resolve(&decode(EXAMPLE).unwrap().settings);
    resolved.wallpaper = None;
    resolved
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

fn gradient(r: Rectangle) -> Image {
    let (w, h) = (r.dx() as u32, r.dy() as u32);
    let mut img = Image::new(w, h);
    for y in 0..h {
        for x in 0..w {
            img.set(x, y, Px::rgba((x * 255 / w) as u8, (y * 255 / h) as u8, 0xC0, 255));
        }
    }
    img
}

fn solid(r: Rectangle, color: Px) -> Image {
    Image::filled(r.dx() as u32, r.dy() as u32, color)
}

/// One desktop presented incrementally on a live `SoftSurface` and compared with
/// a fresh full render (new surface, renderer and presenter) after every step.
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
        let (desk, startup) = WindowedDesktop::with_style(SCREEN, prepared.style);
        let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        let live = OracleLive {
            desk,
            renderer,
            surface: SoftSurface::new(SCREEN),
            presenter: FullScenePresenter::new(GuiMode::Composite),
            resolved,
            screen: SCREEN,
        };
        (live, startup)
    }

    /// Mark `id` as a live GUI window whose client published `image`.
    fn gui(&mut self, id: WinId, image: Image) {
        self.desk.terms.get_mut(&id).unwrap().gui_active = true;
        let publish = self.desk.geometry(id).unwrap().publish().unwrap();
        self.surface.set_gui(id, publish, image);
    }

    fn republish_gui(&mut self, id: WinId, image: Image) {
        let publish = self.desk.geometry(id).unwrap().publish().unwrap();
        self.surface.set_gui(id, publish, image);
    }

    fn present(&mut self, at: Point) {
        self.presenter.present(&mut self.surface, &mut self.renderer, &self.desk, at).unwrap();
    }

    /// From-scratch full render of the current desktop state on a fresh surface.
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
            .unwrap();
        oracle
    }

    /// Present incrementally, then require every pixel to equal a full render.
    fn step(&mut self, what: &str, at: Point) {
        self.present(at);
        let oracle = self.full(at);
        let w = self.screen.dx() as usize;
        let bad: Vec<(usize, usize)> = (0..oracle.screen.pixels.len())
            .filter(|&i| oracle.screen.pixels[i] != self.surface.screen.pixels[i])
            .map(|i| (i % w, i / w))
            .collect();
        assert!(
            bad.is_empty(),
            "{what}: {} screen pixels differ from a from-scratch full render, first at {:?}",
            bad.len(),
            bad.first()
        );
        let bad_retained: Vec<(usize, usize)> = (0..oracle.retained.pixels.len())
            .filter(|&i| oracle.retained.pixels[i] != self.surface.retained.pixels[i])
            .map(|i| (i % w, i / w))
            .collect();
        assert!(
            bad_retained.is_empty(),
            "{what}: {} retained pixels differ from a from-scratch full render, first at {:?}",
            bad_retained.len(),
            bad_retained.first()
        );
    }

    fn resize(&mut self, screen: Rectangle) {
        self.desk.resize_screen(screen);
        self.screen = screen;
        self.surface = SoftSurface::new(screen);
    }

    fn set_style(&mut self, resolved: ResolvedDesktop) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        self.desk.set_style(prepared.style);
        self.renderer.set_font(prepared.font);
        self.resolved = resolved;
    }

    fn at(&self, x: i32, y: i32) -> Px {
        self.surface.screen.pixels[(y * self.screen.dx() + x) as usize]
    }
}

// ---- host-mock full-frame oracle scenarios (physical-hardware gate pending) ----

#[test]
fn empty_desktop_and_removed_content_match_full_frame_oracle() {
    let (mut live, startup) = OracleLive::new(classic());
    live.desk.remove_window(startup);
    live.step("empty desktop after removing initial window", FAR);

    let content = live.desk.alloc_term_window(Some(Rectangle::from_coords(80, 70, 560, 460)));
    live.desk.apply_shell_output(content, "term% echo full frame\nfull frame\n");
    live.step("content added to empty desktop", FAR);

    live.desk.apply_shell_output(content, "term% rm -f full frame\n");
    live.step("content changed", FAR);
    live.desk.remove_window(content);
    live.step("removed content and window", FAR);
}

#[test]
fn pointer_only_movement_and_cursor_restoration_match_full_frame_oracle() {
    let (mut live, id) = OracleLive::new(shadowed());
    live.desk.wm.set_geometry(id, Rectangle::from_coords(85, 77, 767, 537));
    live.step("base window", FAR);

    let inside = live.desk.wm.window(id).unwrap().rect.min + Point::new(40, 40);
    live.step("pointer moved over window", inside);

    let mut bytes = vec![0u8; CURSOR_BYTES];
    bytes[..4].copy_from_slice(&(-2i32).to_be_bytes());
    bytes[4..8].copy_from_slice(&(-2i32).to_be_bytes());
    bytes[40] = 0x80;
    live.desk.terms.get_mut(&id).unwrap().cursor = WinCursor::parse(&bytes);
    assert!(live.desk.wm.window(id).unwrap().rect.contains(inside));
    live.step("custom cursor drawn under pointer", inside);

    live.desk.terms.get_mut(&id).unwrap().cursor = None;
    live.step("custom cursor reset to arrow", inside);
    live.step("pointer moved away restores old cursor", FAR);
    live.step("pointer unchanged is idle", FAR);
}

#[test]
fn resize_matches_full_frame_oracle() {
    let (mut live, startup) = OracleLive::new(classic());
    live.desk.wm.set_geometry(startup, Rectangle::from_coords(64, 64, 678, 524));
    live.desk.apply_shell_output(startup, "term% resize\n");
    live.step("before resize", FAR);

    let smaller = Rectangle::from_coords(0, 0, 800, 600);
    live.resize(smaller);
    live.step("resized smaller with fresh surface", FAR);

    let larger = Rectangle::from_coords(0, 0, 1024, 768);
    live.resize(larger);
    live.step("resized larger with fresh surface", FAR);
}

#[test]
fn style_change_matches_full_frame_oracle() {
    let (mut live, startup) = OracleLive::new(classic());
    live.desk.wm.set_geometry(startup, Rectangle::from_coords(85, 77, 767, 537));
    live.desk.apply_shell_output(startup, "term% style\n");
    live.step("classic style", FAR);

    let dark = ResolvedDesktop {
        palette: Palette::preset(Preset::Dark),
        window_corner_radius: 16,
        ..classic()
    };
    live.set_style(dark);
    live.step("dark rounded style", FAR);

    live.set_style(shadowed());
    live.step("shadowed translucent style", FAR);

    live.set_style(example());
    live.step("example style", FAR);
}

#[test]
fn focus_and_stacking_match_full_frame_oracle() {
    for resolved in [classic(), shadowed(), example()] {
        let (mut live, first) = OracleLive::new(resolved);
        live.desk.wm.set_geometry(first, Rectangle::from_coords(64, 64, 678, 524));
        live.desk.apply_shell_output(first, "term% first\n");
        let second = live.desk.alloc_term_window(Some(Rectangle::from_coords(85, 77, 767, 537)));
        live.desk.apply_shell_output(second, "term% second\n");
        let third = live.desk.alloc_term_window(Some(Rectangle::from_coords(300, 250, 900, 700)));
        live.desk.apply_shell_output(third, "term% third\n");
        live.step("three overlapping windows", FAR);

        click(&mut live.desk, 100, 400);
        assert_eq!(live.desk.wm.focused(), Some(second));
        live.step("focus moved to second", FAR);

        live.desk.wm.focus_and_raise(first);
        live.step("first focused and raised", FAR);

        live.desk.wm.lower(third);
        live.step("third lowered", FAR);

        click(&mut live.desk, 720, 120);
        assert_eq!(live.desk.wm.focused(), Some(second));
        live.step("clicked second in exposed strip", FAR);
    }
}

#[test]
fn close_and_gui_exit_match_full_frame_oracle() {
    for resolved in [classic(), example()] {
        let (mut live, shell) = OracleLive::new(resolved);
        live.desk.wm.set_geometry(shell, Rectangle::from_coords(85, 77, 767, 537));
        live.desk.apply_shell_output(shell, "term% r9ev e009 wins\n");
        let gui = live.desk.alloc_term_window(Some(Rectangle::from_coords(64, 64, 678, 524)));
        let publish = live.desk.geometry(gui).unwrap().publish().unwrap();
        live.gui(gui, gradient(publish));
        live.step("gui window up", FAR);

        live.desk.wm.set_geometry(gui, Rectangle::from_coords(64, 64, 737, 588));
        let publish = live.desk.geometry(gui).unwrap().publish().unwrap();
        live.republish_gui(gui, solid(publish, Px::WHITE));
        live.step("gui window resized", FAR);

        live.desk.terms.get_mut(&gui).unwrap().gui_active = false;
        live.desk.apply_shell_output(gui, "term% ");
        live.step("gui client exited", FAR);

        live.desk.remove_window(gui);
        live.step("gui window closed", FAR);
        assert_ne!(live.at(900, 700), Px::rgba(0, 0, 0, 255));
    }
}

#[test]
fn alternating_disjoint_updates_match_full_frame_oracle() {
    let (mut live, initial) = OracleLive::new(classic());
    live.desk.remove_window(initial);
    let left = live.desk.alloc_term_window(Some(Rectangle::from_coords(24, 24, 320, 260)));
    live.desk.apply_shell_output(left, "term% left 0\n");
    let right = live.desk.alloc_term_window(Some(Rectangle::from_coords(704, 500, 1000, 740)));
    let publish = live.desk.geometry(right).unwrap().publish().unwrap();
    live.gui(right, gradient(publish));
    live.step("disjoint initial state", FAR);

    for tick in 1..=4 {
        if tick % 2 == 1 {
            live.desk.apply_shell_output(left, &format!("term% left {tick}\n"));
            live.step(&format!("left update {tick}"), FAR);
        } else {
            let publish = live.desk.geometry(right).unwrap().publish().unwrap();
            let tone = Px::rgba((tick * 40) as u8, 0x80, 0xC0, 255);
            live.republish_gui(right, solid(publish, tone));
            live.presenter.invalidate(publish);
            live.step(&format!("right update {tick}"), FAR);
        }
    }
    live.step("disjoint idle", FAR);
}

// ---- P2 full-scene contract: production FullScenePresenter presentation ----
// Classification: host mock (Surface op log); physical-hardware gate pending.
// These are the P0 RED contracts adapted to the production `FullScenePresenter`
// wired into `Native.present`.

const CONTRACT_SCREEN: Rectangle = Rectangle::from_coords(0, 0, 640, 480);

struct ContractRig {
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    surface: SoftSurface,
    presenter: FullScenePresenter,
}

impl ContractRig {
    fn new() -> (Self, WinId) {
        let prepared = prepare_style(&classic(), &StdFontSource);
        let (mut desk, startup) = WindowedDesktop::with_style(CONTRACT_SCREEN, prepared.style);
        desk.wm.set_geometry(startup, Rectangle::from_coords(64, 64, 400, 360));
        desk.apply_shell_output(startup, "term% base\n");
        let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        let rig = ContractRig {
            desk,
            renderer,
            surface: SoftSurface::new(CONTRACT_SCREEN),
            presenter: FullScenePresenter::new(GuiMode::Composite),
        };
        (rig, startup)
    }

    fn present(&mut self, at: Point) {
        self.presenter.present(&mut self.surface, &mut self.renderer, &self.desk, at).unwrap();
    }
}

fn assert_scheduled_full_scene(log: &[SurfaceOp], screen: Rectangle, what: &str) {
    let uploads: Vec<SurfaceOp> =
        log.iter().filter(|op| matches!(op, SurfaceOp::Upload { .. })).cloned().collect();
    let shows: Vec<Rectangle> = log
        .iter()
        .filter_map(|op| match op {
            SurfaceOp::Show(rect) => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(
        uploads.len(),
        1,
        "{what}: scheduled frame must upload the complete frame once; got {uploads:?} in {log:?}"
    );
    match &uploads[0] {
        SurfaceOp::Upload { rect, .. } => assert_eq!(
            *rect, screen,
            "{what}: upload must cover the complete screen, not a damage rect; ops {log:?}"
        ),
        _ => unreachable!(),
    }
    assert_eq!(
        shows.len(),
        1,
        "{what}: scheduled frame must show/flip the complete frame once; got {shows:?} in {log:?}"
    );
    assert_eq!(
        shows[0], screen,
        "{what}: show/flip must cover the complete screen, not a per-rectangle show; ops {log:?}"
    );
    assert!(
        log.iter().all(|op| !matches!(op, SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) if *rect != screen)),
        "{what}: partial upload/show op present in {log:?}"
    );
}

fn assert_idle_frame(log: &[SurfaceOp], what: &str) {
    assert!(
        log.iter().all(|op| !matches!(
            op,
            SurfaceOp::Upload { .. }
                | SurfaceOp::Gui { .. }
                | SurfaceOp::Show(_)
                | SurfaceOp::Pointer(_)
        )),
        "{what}: idle frame must not upload, show/flip, or redraw anything; ops {log:?}"
    );
}

#[test]
fn p0_red_contract_scheduled_disjoint_content_changes_are_one_full_upload_and_one_full_show() {
    let (mut rig, startup) = ContractRig::new();
    let other = rig.desk.alloc_term_window(Some(Rectangle::from_coords(420, 280, 620, 460)));
    rig.desk.apply_shell_output(other, "term% other\n");
    rig.present(FAR);
    rig.surface.log.clear();

    rig.desk.apply_shell_output(startup, "term% changed content\nline two\n");
    rig.desk.apply_shell_output(other, "term% changed other\nline three\n");
    rig.present(FAR);
    assert_scheduled_full_scene(
        &rig.surface.log,
        CONTRACT_SCREEN,
        "scheduled disjoint content changes",
    );

    rig.surface.log.clear();
    rig.present(FAR);
    assert_idle_frame(&rig.surface.log, "idle after content change");
}

#[test]
fn p0_red_contract_scheduled_gui_change_is_one_full_upload_and_one_full_show() {
    let (mut rig, startup) = ContractRig::new();
    rig.desk.wm.set_geometry(startup, Rectangle::from_coords(32, 32, 360, 320));
    let gui = rig.desk.alloc_term_window(Some(Rectangle::from_coords(220, 140, 620, 460)));
    let publish = rig.desk.geometry(gui).unwrap().publish().unwrap();
    rig.desk.terms.get_mut(&gui).unwrap().gui_active = true;
    rig.surface.set_gui(gui, publish, gradient(publish));
    rig.present(FAR);
    rig.surface.log.clear();

    rig.desk.wm.set_geometry(gui, Rectangle::from_coords(240, 160, 620, 470));
    let publish = rig.desk.geometry(gui).unwrap().publish().unwrap();
    rig.surface.set_gui(gui, publish, solid(publish, Px::WHITE));
    rig.present(FAR);
    assert_scheduled_full_scene(&rig.surface.log, CONTRACT_SCREEN, "scheduled gui change");

    rig.surface.log.clear();
    rig.present(FAR);
    assert_idle_frame(&rig.surface.log, "idle after gui change");
}

#[test]
fn p0_red_contract_pointer_only_move_is_one_full_upload_and_one_full_show() {
    let (mut rig, _startup) = ContractRig::new();
    rig.present(Point::new(12, 12));
    rig.surface.log.clear();

    rig.present(Point::new(180, 140));
    assert_scheduled_full_scene(&rig.surface.log, CONTRACT_SCREEN, "pointer-only move");
}

#[test]
fn p0_red_contract_idle_frame_does_zero_upload_show_or_flip() {
    let (mut rig, _startup) = ContractRig::new();
    rig.present(FAR);
    let perf = rig.presenter.perf(&rig.renderer);
    assert_eq!(perf.partial_uploads, 0, "full-scene presenter never uploads partial rects");
    assert!(perf.full_uploads >= 1);
    let image = rig.presenter.screen_image();
    assert!(
        image.starts_with(b"   x8r8g8b8           0           0         640         480 "),
        "screen_image keeps the Qscreen header contract"
    );
    assert_eq!(image.len(), 60 + 640 * 480 * 4);
    rig.surface.log.clear();

    rig.present(FAR);
    assert_idle_frame(&rig.surface.log, "idle frame");
}

// ---- P4 scheduling gate contract (host mock; physical-hardware gate pending) ----
// Production `Native::present` is gated by `r9_gpui::FrameScheduler`: state
// changes request a frame, idle loops skip backend presentation entirely, and
// burst requests coalesce into the bounded depth-one pending slot.

#[test]
fn p4_frame_scheduler_gates_full_scene_presentation_and_coalesces_bursts() {
    let (mut rig, startup) = ContractRig::new();
    let mut scheduler = FrameScheduler::new();

    // Idle loop: begin_frame returns no ticket and presentation never runs.
    rig.surface.log.clear();
    for _ in 0..5 {
        assert_eq!(scheduler.begin_frame(), None);
    }
    assert_idle_frame(&rig.surface.log, "idle scheduler loop");
    let stats = scheduler.stats();
    assert_eq!(stats.idle, 5);
    assert_eq!(stats.requested, 0);
    assert_eq!(scheduler.pending_depth(), 0);

    // A state change requests one complete frame and completes as presented.
    scheduler.request();
    let first = scheduler.begin_frame().expect("requested frame");
    assert_eq!(first.sequence, 1);
    assert_eq!(scheduler.pending_depth(), 0);
    assert_eq!(scheduler.in_flight_depth(), 1);
    rig.present(FAR);
    assert_scheduled_full_scene(&rig.surface.log, CONTRACT_SCREEN, "scheduled frame");
    assert!(scheduler.complete(true));
    assert_eq!(scheduler.in_flight_depth(), 0);
    assert_eq!(scheduler.stats().presented, 1);
    assert_eq!(scheduler.stats().dropped, 0);
    rig.surface.log.clear();

    // A burst of state changes coalesces into the bounded pending slot and
    // drives exactly one complete frame.
    rig.desk.apply_shell_output(startup, "term% burst\n");
    for _ in 0..1000 {
        scheduler.request();
    }
    assert_eq!(scheduler.pending_depth(), 1, "pending frame depth is bounded to one");
    let stats = scheduler.stats();
    assert_eq!(stats.requested, 1001);
    assert_eq!(stats.coalesced, 999);
    let burst = scheduler.begin_frame().expect("coalesced frame");
    assert_eq!(burst.sequence, 2);
    rig.present(FAR);
    assert_scheduled_full_scene(&rig.surface.log, CONTRACT_SCREEN, "coalesced burst frame");
    assert!(scheduler.complete(true));

    // A request whose scene state turns out unchanged emits no surface ops and
    // completes as dropped rather than presented.
    rig.surface.log.clear();
    scheduler.request();
    let noop = scheduler.begin_frame().expect("scheduled no-op frame");
    assert_eq!(noop.sequence, 3);
    rig.present(FAR);
    assert_idle_frame(&rig.surface.log, "scheduled frame with no visible change");
    assert!(scheduler.complete(false));
    assert_eq!(scheduler.stats().presented, 2);
    assert_eq!(scheduler.stats().dropped, 1);

    // Requests while a frame is in flight coalesce into one bounded follow-up;
    // an error/drop completes the in-flight ticket without presentation.
    scheduler.request();
    let in_flight = scheduler.begin_frame().expect("in-flight frame");
    assert_eq!(in_flight.sequence, 4);
    for _ in 0..50 {
        scheduler.request();
    }
    assert_eq!(scheduler.pending_depth(), 1);
    assert!(scheduler.complete(false));
    assert_eq!(scheduler.stats().dropped, 2);
    let follow = scheduler.begin_frame().expect("coalesced follow-up frame");
    assert_eq!(follow.sequence, 5);
    assert!(scheduler.complete(true));
    assert_eq!(scheduler.pending_depth(), 0);
    assert_eq!(scheduler.in_flight_depth(), 0);
    rig.surface.log.clear();
    for _ in 0..3 {
        assert_eq!(scheduler.begin_frame(), None);
    }
    assert_idle_frame(&rig.surface.log, "idle after scheduler drain");
}

// ---- P2 production wiring and semantics contract (host mock; physical-hardware gate pending) ----
// P2 wiring:
// - desktop.rs `serve` constructs `FullScenePresenter::new(composite.mode())`;
// - `Native::present` tries V3D, then Mali, then `FullScenePresenter::present`
//   over DrawTarget/DeviceSurface, matching V3D -> Mali -> CPU /dev/draw;
// - the legacy damage-driven presenter is retained only as `LegacyPresenter`
//   reference code and is never selected by production.
// `RioScenePresenter` keeps the same full-scene scheduling gate in gpui_compositor.

struct SinkSurface;

impl GpuiSurface for SinkSurface {
    fn fill_rect(&self, _rect: Rectangle, _color: r9_draw::Color) -> io::Result<()> {
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn p0_wiring_identity_rio_scene_presenter_is_test_only_software_fallback() {
    let surface = Rc::new(SinkSurface);
    let mut presenter = RioScenePresenter::new(
        None,
        surface as Rc<dyn GpuiSurface>,
        CONTRACT_SCREEN.dx() as u32,
        CONTRACT_SCREEN.dy() as u32,
    );
    assert!(!presenter.uses_gpu());
    assert_eq!(presenter.state().label(), "software_fallback");
    match presenter.state() {
        RioPresenterState::SoftwareFallback { reason } => {
            assert!(reason.contains("no GPU window factory"), "{reason}");
        }
        other => panic!("unexpected state {other:?}"),
    }
    assert_eq!(presenter.render_path(), WindowRenderPath::SoftwareFallback);

    let scene = Scene::new(CONTRACT_SCREEN);
    let first =
        presenter.render_damaged(&scene, &[]).expect("pending full repaint").expect("frame");
    assert!(first.software);
    assert_eq!(presenter.stats().full_repaints, 1);
    assert!(presenter.render_damaged(&scene, &[]).expect("idle").is_none());
}

// ---- P5 explicit Layout -> Prepaint -> Paint phases (host mock) ----

#[test]
fn p5_full_scene_presenter_runs_explicit_phases_and_skips_idle() {
    let (mut rig, startup) = ContractRig::new();
    assert_eq!(rig.presenter.phase_counts(), PhaseCounts::default());
    assert!(rig.presenter.phase_log().is_empty());

    rig.present(FAR);
    let first = rig.presenter.phase_counts();
    assert_eq!(first, PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 });
    assert_eq!(
        rig.presenter.phase_log(),
        &[
            PhaseEntry { sequence: 1, phase: FramePhase::Layout },
            PhaseEntry { sequence: 1, phase: FramePhase::Prepaint },
            PhaseEntry { sequence: 1, phase: FramePhase::Paint },
        ]
    );

    // Idle frame: no phase, no layout/prepaint/paint work, no surface ops.
    rig.surface.log.clear();
    rig.present(FAR);
    assert_idle_frame(&rig.surface.log, "P5 idle frame");
    assert_eq!(rig.presenter.phase_counts(), first);
    assert_eq!(rig.presenter.phase_log().len(), 3);

    // Content change: all three phases run again in order for one complete frame.
    rig.desk.apply_shell_output(startup, "term% p5 phases\n");
    rig.surface.log.clear();
    rig.present(FAR);
    assert_scheduled_full_scene(&rig.surface.log, CONTRACT_SCREEN, "P5 content frame");
    assert_eq!(
        rig.presenter.phase_counts(),
        PhaseCounts { layout_phases: 2, prepaint_phases: 2, paint_phases: 2 }
    );
    assert_eq!(
        &rig.presenter.phase_log()[3..],
        &[
            PhaseEntry { sequence: 2, phase: FramePhase::Layout },
            PhaseEntry { sequence: 2, phase: FramePhase::Prepaint },
            PhaseEntry { sequence: 2, phase: FramePhase::Paint },
        ]
    );

    // Pointer-only move still runs Layout -> Prepaint -> Paint and full Paint.
    rig.surface.log.clear();
    rig.present(Point::new(12, 12));
    assert_scheduled_full_scene(&rig.surface.log, CONTRACT_SCREEN, "P5 pointer-only frame");
    assert_eq!(
        rig.presenter.phase_counts(),
        PhaseCounts { layout_phases: 3, prepaint_phases: 3, paint_phases: 3 }
    );
    assert_eq!(
        &rig.presenter.phase_log()[6..],
        &[
            PhaseEntry { sequence: 3, phase: FramePhase::Layout },
            PhaseEntry { sequence: 3, phase: FramePhase::Prepaint },
            PhaseEntry { sequence: 3, phase: FramePhase::Paint },
        ]
    );
}
