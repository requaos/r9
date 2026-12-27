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
use r9_desktop_config::{
    OrnamentTheme, Ornaments, Palette, PillarFade, PillarLedges, Preset, ResolvedDesktop, Rgba,
    ShadowSpec, decode, resolve,
};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_gpui::{FrameScheduler, Scene, SoftwareSurface as GpuiSurface, WindowRenderPath};
use rio::desktop::{
    DragMode, FullScenePresenter, GuiMode, ResizeCorner, SceneRenderer, SoftSurface, SurfaceOp,
    WindowedDesktop, prepare_style,
};
use rio::frame_phases::{FramePhase, PhaseCounts, PhaseEntry};
use rio::gpui_compositor::{RioPresenterState, RioScenePresenter};
use rio::ornament::{OrnamentQuad, OrnamentUpdate};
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
    now: u64,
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
            now: 0,
        };
        (live, startup)
    }

    /// Sync ornaments at `now`, feeding scheduling-bounds hints like Native.
    fn sync_ornaments(&mut self, now: u64) -> OrnamentUpdate {
        self.now = now;
        let update = self.desk.sync_ornaments(now);
        if update.visual_changed
            && let Some(rect) = update.scheduling_bounds
        {
            self.presenter.invalidate(rect);
        }
        update
    }

    /// Sync ornaments without explicit presenter invalidation hints.
    fn sync_ornaments_no_hint(&mut self, now: u64) -> OrnamentUpdate {
        self.now = now;
        self.desk.sync_ornaments(now)
    }

    fn ornament_deadline(&self) -> Option<u64> {
        self.desk.next_ornament_deadline()
    }

    fn quads(&self, id: WinId) -> &[OrnamentQuad] {
        self.desk.ornaments.quads_for_window(id)
    }

    fn has_ornament_art(&self) -> bool {
        self.desk
            .wm
            .visible_windows()
            .into_iter()
            .any(|id| !self.desk.ornaments.quads_for_window(id).is_empty())
    }

    fn advance_until_art(&mut self, mut now: u64, max_steps: usize) -> (u64, OrnamentUpdate) {
        let mut last = OrnamentUpdate::default();
        for step in 0..=max_steps {
            if self.has_ornament_art() {
                return (now, last);
            }
            if step > 0 {
                let Some(deadline) = self.ornament_deadline() else { break };
                now = deadline.max(now);
            }
            last = self.sync_ornaments(now);
            if self.has_ornament_art() {
                return (now, last);
            }
        }
        panic!("ornament art did not appear within {max_steps} steps");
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

    fn set_style_at(&mut self, resolved: ResolvedDesktop, now: u64) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        self.desk.set_style_at(prepared.style, now);
        self.renderer.set_font(prepared.font);
        self.resolved = resolved;
        self.now = now;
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

// ---- O3 ornament full-frame integration (host mock; physical-hardware gate pending) ----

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

fn with_ornaments(ornaments: Ornaments, base: ResolvedDesktop) -> ResolvedDesktop {
    ResolvedDesktop { ornaments, ..base }
}

fn assert_quads_exterior_ff(
    quads: &[OrnamentQuad],
    owner: Rectangle,
    screen: Rectangle,
) {
    let owner = owner.canonical();
    let screen = screen.canonical();
    assert!(!quads.is_empty(), "expected ornament quads");
    for q in quads {
        assert!(!q.rect.is_empty(), "empty quad {q:?}");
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

fn assert_full_base_and_show(log: &[SurfaceOp], screen: Rectangle, what: &str) {
    let base_uploads = log
        .iter()
        .filter(|op| matches!(op, SurfaceOp::Upload { blend: false, .. }))
        .count();
    assert_eq!(base_uploads, 1, "{what}: one complete base upload; ops {log:?}");
    let shows: Vec<&SurfaceOp> =
        log.iter().filter(|op| matches!(op, SurfaceOp::Show(_))).collect();
    assert_eq!(shows.len(), 1, "{what}: one complete show; ops {log:?}");
    assert_eq!(shows[0], &SurfaceOp::Show(screen), "{what}: full-screen show");
    assert!(
        log.iter().all(|op| !matches!(
            op,
            SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) if *rect != screen
        )),
        "{what}: partial upload/show op in {log:?}"
    );
}

#[test]
fn disabled_ornaments_match_classic_control_and_idle_frames_emit_nothing() {
    let base = 2_000u64;
    let custom_disabled = Ornaments {
        enable: false,
        dwell_delay_ms: 0,
        growth_tick_ms: 10,
        default_theme: OrnamentTheme::Filigree,
        pillar_ledges: PillarLedges::ScreenBottom,
        pillar_fade: PillarFade::SmoothAlpha,
        vine_sway: true,
    };
    for ornaments in [Ornaments::default(), custom_disabled] {
        let (mut control, control_id) = OracleLive::new(classic());
        let (mut live, live_id) =
            OracleLive::new(with_ornaments(ornaments, classic()));
        let rect = Rectangle::from_coords(180, 150, 580, 430);
        for (desk, id) in [(&mut control.desk, control_id), (&mut live.desk, live_id)] {
            desk.wm.set_geometry(id, rect);
            desk.apply_shell_output(id, "term% disabled\n");
        }
        for t in [base, base + 10_000, base + 1_000_000] {
            let update = live.sync_ornaments(t);
            assert_eq!(update, OrnamentUpdate::default());
            assert_eq!(live.ornament_deadline(), None);
            control.sync_ornaments(t);
            live.step(&format!("disabled at {t}"), FAR);
            control.step("disabled control", FAR);
            assert_eq!(live.surface.screen.pixels, control.surface.screen.pixels);
            assert_eq!(live.surface.retained.pixels, control.surface.retained.pixels);
        }
        let before = live.presenter.phase_counts();
        live.surface.log.clear();
        live.present(FAR);
        assert_idle_frame(&live.surface.log, "disabled idle");
        assert_eq!(live.presenter.phase_counts(), before);
    }
}

#[test]
fn ornament_dwell_and_growth_transitions_match_fresh_full_frame_oracle() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 500, 125);
    let (mut live, id) = OracleLive::new(with_ornaments(orn, classic()));
    let rect = Rectangle::from_coords(180, 160, 560, 420);
    live.desk.wm.set_geometry(id, rect);
    live.desk.apply_shell_output(id, "term% ornaments\n");
    let base = 50_000u64;

    live.surface.log.clear();
    let update = live.sync_ornaments(base);
    assert!(!update.visual_changed);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), Some(base + 500));
    live.step("initial before dwell", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "initial frame");
    let idle_counts = live.presenter.phase_counts();
    live.surface.log.clear();
    live.present(FAR);
    assert_idle_frame(&live.surface.log, "idle before dwell");
    assert_eq!(live.presenter.phase_counts(), idle_counts);

    let update = live.sync_ornaments(base + 499);
    assert!(!update.visual_changed, "no timer frame before dwell expiry");
    assert_eq!(live.ornament_deadline(), Some(base + 500));
    live.surface.log.clear();
    live.present(FAR);
    assert_idle_frame(&live.surface.log, "still before dwell");

    let update = live.sync_ornaments(base + 500);
    assert_eq!(
        live.ornament_deadline(),
        Some(base + 500 + 125),
        "dwell expiry schedules first growth deadline without artificial progress"
    );
    let mut now = base + 500;
    let mut first_visual = update.visual_changed;
    for _ in 0..2000 {
        if first_visual {
            break;
        }
        let deadline = live.ornament_deadline().expect("growing deadline");
        now = deadline;
        let update = live.sync_ornaments(now);
        first_visual = update.visual_changed;
    }
    assert!(first_visual, "dwell/growth must produce ornament art");
    assert!(live.has_ornament_art());
    live.surface.log.clear();
    live.step("dwell/growth visual transition", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "ornament visual frame");

    let disabled = with_ornaments(Ornaments::default(), classic());
    let (mut control, control_id) = OracleLive::new(disabled);
    control.desk.wm.set_geometry(control_id, rect);
    control.desk.apply_shell_output(control_id, "term% ornaments\n");
    control.sync_ornaments(now);
    control.step("disabled control", FAR);
    let width = SCREEN.dx() as usize;
    let mut changed = 0usize;
    for y in 0..SCREEN.dy() {
        for x in 0..SCREEN.dx() {
            let index = y as usize * width + x as usize;
            if live.surface.screen.pixels[index] != control.surface.screen.pixels[index] {
                changed += 1;
                assert!(
                    !rect.contains(Point::new(x, y)),
                    "ornament changed pixel inside owner at ({x},{y})"
                );
            }
        }
    }
    assert!(changed > 0, "enabled ornaments must change exterior pixels");

    let counts = live.presenter.phase_counts();
    live.surface.log.clear();
    live.present(FAR);
    assert_idle_frame(&live.surface.log, "idle after ornament frame");
    assert_eq!(live.presenter.phase_counts(), counts);

    // Advance to a later growth transition. Sync without explicit presenter
    // invalidation: the ornament revision alone must schedule a complete frame.
    let before_rev = live.desk.ornament_visual_revision();
    let mut grew = None;
    for _ in 0..2000 {
        let Some(deadline) = live.ornament_deadline() else { break };
        now = deadline.max(now + 1);
        let update = live.sync_ornaments_no_hint(now);
        if update.visual_changed {
            grew = Some(update);
            break;
        }
    }
    let grew = grew.expect("growth transition must occur before static maturity");
    assert!(grew.scheduling_bounds.is_some());
    assert!(live.desk.ornament_visual_revision() > before_rev);
    live.surface.log.clear();
    live.step("growth transition without explicit hint", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "revision-scheduled growth frame");
}

#[test]
fn ornament_move_resize_and_sweep_shed_art_and_match_fresh_oracle() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 200, 125);
    let (mut live, id) = OracleLive::new(with_ornaments(orn, classic()));
    let rect = Rectangle::from_coords(200, 160, 520, 380);
    live.desk.wm.set_geometry(id, rect);
    live.desk.apply_shell_output(id, "term% shed\n");
    let base = 60_000u64;
    live.sync_ornaments(base);
    let (now, _) = live.advance_until_art(base, 400);
    live.step("art present", FAR);

    let moved = Rectangle::from_coords(160, 130, 480, 350);
    live.desk.wm.set_geometry(id, moved);
    let t = now + 1;
    let update = live.sync_ornaments(t);
    assert!(update.visual_changed);
    assert!(update.scheduling_bounds.is_some());
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), Some(t + 200));
    live.surface.log.clear();
    live.step("after move", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "move shed frame");

    let (t2, _) = live.advance_until_art(t, 400);
    let resized = Rectangle::from_coords(160, 130, 520, 410);
    live.desk.wm.set_geometry(id, resized);
    let t3 = t2 + 1;
    let update = live.sync_ornaments(t3);
    assert!(update.visual_changed);
    assert!(update.scheduling_bounds.is_some());
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), Some(t3 + 200));
    live.surface.log.clear();
    live.step("after resize", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "resize shed frame");

    let (t4, _) = live.advance_until_art(t3, 400);
    live.desk.drag = DragMode::Resizing {
        id,
        corner: ResizeCorner::SE,
        anchor: resized.min,
        orig: resized,
    };
    let t5 = t4 + 1;
    let update = live.sync_ornaments(t5);
    assert!(update.visual_changed);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), None);
    live.surface.log.clear();
    live.step("after sweep start", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "sweep shed frame");

    let dragged = Rectangle::from_coords(160, 130, 560, 430);
    live.desk.wm.set_geometry(id, dragged);
    let update = live.sync_ornaments(t5 + 1);
    assert!(!update.visual_changed);
    live.step("during sweep geometry change", FAR);

    live.desk.drag = DragMode::None;
    let t6 = t5 + 2;
    let update = live.sync_ornaments(t6);
    assert!(!update.visual_changed);
    assert_eq!(live.ornament_deadline(), Some(t6 + 200));
    live.step("after sweep release", FAR);
    let (mut t7, _) = live.advance_until_art(t6, 400);
    live.step("re-grown after sweep", FAR);

    let quads = live.quads(id).to_vec();
    let rev = live.desk.ornament_visual_revision();
    let deadline = live.ornament_deadline();
    live.desk.drag = DragMode::SweepNew {
        start: Some(Point::new(1, 1)),
        current: Point::new(9, 9),
        button: 1,
    };
    let update = live.sync_ornaments(t7);
    assert!(!update.visual_changed);
    assert_eq!(live.quads(id), quads.as_slice());
    assert_eq!(live.desk.ornament_visual_revision(), rev);
    assert_eq!(live.ornament_deadline(), deadline);
    let _ = &mut t7;
}

#[test]
fn ornament_hide_close_and_workspace_changes_remove_art_and_match_fresh_oracle() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 200, 125);
    let (mut live, id) = OracleLive::new(with_ornaments(orn, classic()));
    let rect = Rectangle::from_coords(200, 160, 520, 380);
    live.desk.wm.set_geometry(id, rect);
    live.desk.apply_shell_output(id, "term% hide\n");
    let base = 70_000u64;
    live.sync_ornaments(base);
    let (now, _) = live.advance_until_art(base, 400);
    live.step("art", FAR);

    live.desk.wm.hide_window(id);
    let t = now + 1;
    let update = live.sync_ornaments(t);
    assert!(update.visual_changed);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), None);
    assert_eq!(live.desk.ornaments.resource_stats().windows, 0);
    live.surface.log.clear();
    live.step("hidden", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "hide removal frame");

    live.desk.wm.unhide_window(id);
    let t2 = t + 1;
    let update = live.sync_ornaments(t2);
    assert!(!update.visual_changed);
    assert_eq!(live.ornament_deadline(), Some(t2 + 200));
    live.step("unhidden", FAR);
    let (t3, _) = live.advance_until_art(t2, 400);
    live.step("re-grown", FAR);

    live.desk.wm.execute_vdesk_script("new local desk2\nfocus 2\n").unwrap();
    let t4 = t3 + 1;
    let update = live.sync_ornaments(t4);
    assert!(update.visual_changed);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), None);
    live.surface.log.clear();
    live.step("off workspace", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "workspace removal frame");

    live.desk.wm.execute_vdesk_script("focus 1\n").unwrap();
    let t5 = t4 + 1;
    let update = live.sync_ornaments(t5);
    assert!(!update.visual_changed);
    assert_eq!(live.ornament_deadline(), Some(t5 + 200));
    live.step("back on workspace", FAR);
    let (t6, _) = live.advance_until_art(t5, 400);
    live.step("workspace art", FAR);

    live.desk.remove_window(id);
    let t7 = t6 + 1;
    let update = live.sync_ornaments(t7);
    assert!(update.visual_changed);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), None);
    live.surface.log.clear();
    live.step("closed", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "close removal frame");
}

#[test]
fn focus_content_cursor_and_restack_preserve_ornament_state() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 200, 125);
    let (mut live, a) = OracleLive::new(with_ornaments(orn, classic()));
    live.desk.wm.set_geometry(a, Rectangle::from_coords(120, 100, 420, 300));
    let b = live.desk.alloc_term_window(Some(Rectangle::from_coords(520, 380, 860, 640)));
    live.desk.apply_shell_output(a, "term% a\n");
    live.desk.apply_shell_output(b, "term% b\n");
    let base = 80_000u64;
    live.sync_ornaments(base);
    let (mut now, _) = live.advance_until_art(base, 400);
    for _ in 0..400 {
        if !live.quads(a).is_empty() && !live.quads(b).is_empty() {
            break;
        }
        let deadline = live.ornament_deadline().expect("growing deadline");
        now = deadline;
        live.sync_ornaments(now);
    }
    assert!(!live.quads(a).is_empty());
    assert!(!live.quads(b).is_empty());
    live.step("two windows art", FAR);
    let qa = live.quads(a).to_vec();
    let qb = live.quads(b).to_vec();
    let rev = live.desk.ornament_visual_revision();
    let deadline = live.ornament_deadline();

    live.desk.wm.focus_and_raise(a);
    let update = live.sync_ornaments(now);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(live.desk.ornament_visual_revision(), rev);
    assert_eq!(live.quads(a), qa.as_slice());
    assert_eq!(live.quads(b), qb.as_slice());
    assert_eq!(live.ornament_deadline(), deadline);
    live.step("focus changed", FAR);

    live.desk.apply_shell_output(b, "term% b changed content\n");
    let update = live.sync_ornaments(now);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(live.desk.ornament_visual_revision(), rev);
    assert_eq!(live.quads(a), qa.as_slice());
    assert_eq!(live.quads(b), qb.as_slice());
    assert_eq!(live.ornament_deadline(), deadline);
    live.step("content changed", FAR);

    let mut bytes = vec![0u8; CURSOR_BYTES];
    bytes[..4].copy_from_slice(&(-2i32).to_be_bytes());
    bytes[4..8].copy_from_slice(&(-2i32).to_be_bytes());
    bytes[40] = 0x80;
    live.desk.terms.get_mut(&a).unwrap().cursor = WinCursor::parse(&bytes);
    let inside = live.desk.wm.window(a).unwrap().rect.min + Point::new(40, 40);
    let update = live.sync_ornaments(now);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(live.desk.ornament_visual_revision(), rev);
    assert_eq!(live.quads(a), qa.as_slice());
    assert_eq!(live.quads(b), qb.as_slice());
    assert_eq!(live.ornament_deadline(), deadline);
    live.step("cursor changed", inside);

    live.desk.wm.lower(a);
    let update = live.sync_ornaments(now);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(live.desk.ornament_visual_revision(), rev);
    assert_eq!(live.quads(a), qa.as_slice());
    assert_eq!(live.quads(b), qb.as_slice());
    assert_eq!(live.ornament_deadline(), deadline);
    live.step("restacked", FAR);
}

#[test]
fn label_driven_theme_change_starts_new_dwell_and_same_resolved_theme_preserves() {
    let orn = ornaments_cfg(OrnamentTheme::ByLabel, 300, 125);
    let (mut live, id) = OracleLive::new(with_ornaments(orn, classic()));
    live.desk.wm.set_geometry(id, Rectangle::from_coords(200, 160, 520, 380));
    live.desk.wm.window_mut(id).unwrap().label = "plain".into();
    live.desk.apply_shell_output(id, "term% label\n");
    let base = 90_000u64;
    live.sync_ornaments(base);
    let (now, _) = live.advance_until_art(base, 400);
    live.step("moss art", FAR);
    let quads_art = live.quads(id).to_vec();
    let rev_art = live.desk.ornament_visual_revision();
    let deadline_art = live.ornament_deadline();
    assert!(!quads_art.is_empty());

    live.desk.wm.window_mut(id).unwrap().label = "garden".into();
    let update = live.sync_ornaments(now);
    assert!(!update.visual_changed);
    assert_eq!(live.desk.ornament_visual_revision(), rev_art);
    assert_eq!(live.quads(id), quads_art.as_slice());
    assert_eq!(live.ornament_deadline(), deadline_art);

    live.desk.wm.window_mut(id).unwrap().label = "acme".into();
    let t = now + 1;
    let update = live.sync_ornaments(t);
    assert!(update.visual_changed);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.desk.ornament_visual_revision(), rev_art + 1);
    assert_eq!(live.ornament_deadline(), Some(t + 300));
    live.surface.log.clear();
    live.step("label theme change", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "label theme change frame");
    let (now2, _) = live.advance_until_art(t, 400);
    assert!(!live.quads(id).is_empty());
    live.step("new theme art", FAR);
    let _ = now2;
}

#[test]
fn config_activation_enable_disable_and_theme_swap_match_fresh_oracle() {
    let (mut live, id) = OracleLive::new(classic());
    let rect = Rectangle::from_coords(200, 160, 520, 380);
    live.desk.wm.set_geometry(id, rect);
    live.desk.apply_shell_output(id, "term% config\n");
    live.step("classic initial", FAR);
    let base = 100_000u64;

    let enabled_orn = ornaments_cfg(OrnamentTheme::Moss, 300, 125);
    let enabled_res = with_ornaments(enabled_orn.clone(), classic());
    live.set_style_at(enabled_res, base);
    let update = live.sync_ornaments(base);
    assert!(!update.visual_changed);
    assert_eq!(live.desk.ornaments.config(), &enabled_orn);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), Some(base + 300));
    live.surface.log.clear();
    live.step("activation enabled style", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "style enable frame");
    let (now, _) = live.advance_until_art(base, 400);
    live.step("enabled art", FAR);
    assert!(!live.quads(id).is_empty());
    let rev_art = live.desk.ornament_visual_revision();

    let serif_orn = Ornaments { default_theme: OrnamentTheme::Serifs, ..enabled_orn };
    let serif_res = with_ornaments(serif_orn.clone(), classic());
    live.set_style_at(serif_res, now);
    assert_eq!(live.desk.ornaments.config(), &serif_orn);
    assert_eq!(live.desk.ornament_visual_revision(), rev_art);
    let t = now + 1;
    let update = live.sync_ornaments(t);
    assert!(update.visual_changed);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.desk.ornament_visual_revision(), rev_art + 1);
    assert_eq!(live.ornament_deadline(), Some(t + 300));
    live.surface.log.clear();
    live.step("theme swap cleared", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "theme swap clear frame");
    let (now2, _) = live.advance_until_art(t, 400);
    assert!(!live.quads(id).is_empty());
    live.step("new theme art", FAR);
    let rev_serif = live.desk.ornament_visual_revision();

    let disabled_orn = Ornaments { enable: false, ..serif_orn };
    let disabled_res = with_ornaments(disabled_orn, classic());
    let t2 = now2 + 1;
    live.set_style_at(disabled_res, t2);
    assert!(live.quads(id).is_empty());
    assert_eq!(live.ornament_deadline(), None);
    assert_eq!(
        live.desk.ornaments.resource_stats(),
        rio::ornament::OrnamentResourceStats::default()
    );
    let update = live.sync_ornaments(t2);
    assert!(!update.visual_changed);
    live.surface.log.clear();
    live.step("disabled by activation", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "disable full frame");
    assert!(live.desk.ornament_visual_revision() > rev_serif);
    let counts = live.presenter.phase_counts();
    live.surface.log.clear();
    live.present(FAR);
    assert_idle_frame(&live.surface.log, "disabled idle");
    assert_eq!(live.presenter.phase_counts(), counts);
}

#[test]
fn lower_ornament_is_occluded_by_higher_window_and_matches_fresh_oracle() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 150, 125);
    let (mut live, lower) = OracleLive::new(with_ornaments(orn.clone(), classic()));
    live.desk.wm.set_geometry(lower, Rectangle::from_coords(300, 250, 700, 500));
    let upper = live.desk.alloc_term_window(Some(Rectangle::from_coords(8, 8, 1016, 760)));
    let (mut control, c_lower) =
        OracleLive::new(with_ornaments(Ornaments::default(), classic()));
    control.desk.wm.set_geometry(c_lower, Rectangle::from_coords(300, 250, 700, 500));
    let _c_upper =
        control.desk.alloc_term_window(Some(Rectangle::from_coords(8, 8, 1016, 760)));
    let base = 110_000u64;
    live.sync_ornaments(base);
    control.sync_ornaments(base);
    let (mut now, _) = live.advance_until_art(base, 400);
    for _ in 0..400 {
        if !live.quads(lower).is_empty() && !live.quads(upper).is_empty() {
            break;
        }
        let deadline = live.ornament_deadline().expect("growing deadline");
        now = deadline;
        live.sync_ornaments(now);
    }
    let order = live.desk.wm.visible_windows();
    let lower_pos = order.iter().position(|&id| id == lower).unwrap();
    let upper_pos = order.iter().position(|&id| id == upper).unwrap();
    assert!(lower_pos < upper_pos, "lower window must sit below upper window");
    assert!(!live.quads(lower).is_empty());
    assert!(!live.quads(upper).is_empty());
    live.surface.log.clear();
    live.step("stacked ornaments", FAR);
    assert_scheduled_full_scene(&live.surface.log, SCREEN, "stacked ornament frame");
    control.step("disabled stacked control", FAR);

    let upper_inner = live.desk.geometry(upper).unwrap().inner();
    let lower_quad = live
        .quads(lower)
        .iter()
        .find_map(|q| {
            let hit = q.rect.intersect(upper_inner)?;
            (!hit.is_empty()).then_some((q.clone(), hit))
        })
        .expect("lower ornament must lie under upper opaque body");
    let (_q, hit) = lower_quad;
    let p = Point::new((hit.min.x + hit.max.x) / 2, (hit.min.y + hit.max.y) / 2);
    assert!(upper_inner.contains(p));
    assert_eq!(
        live.at(p.x, p.y),
        control.at(p.x, p.y),
        "higher opaque body must occlude lower ornament at {p:?}"
    );
    let _ = now;
}

#[test]
fn higher_window_ornament_is_painted_after_gui_hole_and_matches_fresh_oracle() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 150, 125);
    let (mut live, gui) = OracleLive::new(with_ornaments(orn.clone(), classic()));
    live.desk.wm.set_geometry(gui, Rectangle::from_coords(8, 8, 1016, 760));
    let publish = live.desk.geometry(gui).unwrap().publish().unwrap();
    live.gui(gui, gradient(publish));
    let higher = live.desk.alloc_term_window(Some(Rectangle::from_coords(400, 300, 640, 480)));
    live.desk.apply_shell_output(higher, "term% above gui\n");

    let (mut control, cgui) =
        OracleLive::new(with_ornaments(Ornaments::default(), classic()));
    control.desk.wm.set_geometry(cgui, Rectangle::from_coords(8, 8, 1016, 760));
    let cpublish = control.desk.geometry(cgui).unwrap().publish().unwrap();
    control.gui(cgui, gradient(cpublish));
    let chigher =
        control.desk.alloc_term_window(Some(Rectangle::from_coords(400, 300, 640, 480)));
    control.desk.apply_shell_output(chigher, "term% above gui\n");

    let base = 120_000u64;
    live.sync_ornaments(base);
    control.sync_ornaments(base);
    let (mut now, _) = live.advance_until_art(base, 400);
    for _ in 0..400 {
        if !live.quads(higher).is_empty() {
            break;
        }
        let deadline = live.ornament_deadline().expect("growing deadline");
        now = deadline;
        live.sync_ornaments(now);
    }
    assert!(!live.quads(higher).is_empty());
    live.surface.log.clear();
    live.step("gui hole overlay ornaments", FAR);
    let ops = std::mem::take(&mut live.surface.log);
    assert_full_base_and_show(&ops, SCREEN, "gui hole overlay frame");
    assert!(
        ops.iter().any(|op| matches!(op, SurfaceOp::Upload { blend: true, rect } if *rect == SCREEN)),
        "higher windows after the GUI hole must blend a complete overlay slice: {ops:?}"
    );
    assert!(
        ops.iter().any(|op| matches!(op, SurfaceOp::Gui { win, .. } if *win == gui)),
        "live GUI publication must be drawn in the overlay plan: {ops:?}"
    );
    control.step("disabled gui control", FAR);

    let gui_publish = live.desk.geometry(gui).unwrap().publish().unwrap();
    let higher_outer = live.desk.wm.window(higher).unwrap().rect;
    let (p, alpha) = live
        .quads(higher)
        .iter()
        .find_map(|q| {
            if q.color.a == 0 {
                return None;
            }
            let hit = q.rect.intersect(gui_publish)?;
            if hit.is_empty() {
                return None;
            }
            Some((
                Point::new((hit.min.x + hit.max.x) / 2, (hit.min.y + hit.max.y) / 2),
                q.color.a,
            ))
        })
        .expect("higher ornament must overlap the GUI publish area");
    assert!(!higher_outer.contains(p));
    let live_px = live.at(p.x, p.y);
    let control_px = control.at(p.x, p.y);
    assert_ne!(
        live_px, control_px,
        "higher ornament (alpha {alpha}) must paint after the GUI image at {p:?}"
    );
    let _ = now;
}

#[test]
fn ornaments_are_exterior_and_leave_hit_testing_and_client_geometry_unchanged() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 150, 125);
    let (mut live, a) = OracleLive::new(with_ornaments(orn, classic()));
    live.desk.wm.set_geometry(a, Rectangle::from_coords(200, 160, 520, 380));
    let b = live.desk.alloc_term_window(Some(Rectangle::from_coords(560, 300, 900, 600)));
    let (mut control, ca) =
        OracleLive::new(with_ornaments(Ornaments::default(), classic()));
    control.desk.wm.set_geometry(ca, Rectangle::from_coords(200, 160, 520, 380));
    let cb = control.desk.alloc_term_window(Some(Rectangle::from_coords(560, 300, 900, 600)));
    let base = 140_000u64;
    live.sync_ornaments(base);
    control.sync_ornaments(base);
    let (mut now, _) = live.advance_until_art(base, 400);
    for _ in 0..400 {
        if !live.quads(a).is_empty() && !live.quads(b).is_empty() {
            break;
        }
        let deadline = live.ornament_deadline().expect("growing deadline");
        now = deadline;
        live.sync_ornaments(now);
    }
    assert!(!live.quads(a).is_empty());
    assert!(!live.quads(b).is_empty());
    live.step("enabled exterior", FAR);
    control.step("disabled exterior control", FAR);

    for (id, cid) in [(a, ca), (b, cb)] {
        let owner = live.desk.wm.window(id).unwrap().rect;
        let c_owner = control.desk.wm.window(cid).unwrap().rect;
        assert_eq!(owner, c_owner);
        let g = live.desk.geometry(id).unwrap();
        let cg = control.desk.geometry(cid).unwrap();
        assert_eq!(g.outer(), cg.outer());
        assert_eq!(g.inner(), cg.inner());
        assert_eq!(g.publish(), cg.publish());
        let quads = live.quads(id);
        assert_quads_exterior_ff(quads, owner, SCREEN);
        for q in quads {
            let p = Point::new(q.rect.min.x, q.rect.min.y);
            assert!(!owner.contains(p));
            assert_eq!(live.desk.wm.hit_test(p), control.desk.wm.hit_test(p));
        }
    }
    for y in (0..SCREEN.dy()).step_by(19) {
        for x in (0..SCREEN.dx()).step_by(23) {
            let p = Point::new(x, y);
            assert_eq!(
                live.desk.wm.hit_test(p),
                control.desk.wm.hit_test(p),
                "hit test changed at exterior grid point {p:?}"
            );
        }
    }
    let width = SCREEN.dx() as usize;
    let a_outer = live.desk.wm.window(a).unwrap().rect;
    let b_outer = live.desk.wm.window(b).unwrap().rect;
    let mut changed = 0usize;
    for y in 0..SCREEN.dy() {
        for x in 0..SCREEN.dx() {
            let index = y as usize * width + x as usize;
            if live.surface.screen.pixels[index] != control.surface.screen.pixels[index] {
                changed += 1;
                let p = Point::new(x, y);
                assert!(!a_outer.contains(p) && !b_outer.contains(p));
            }
        }
    }
    assert!(changed > 0, "enabled ornaments must change exterior pixels");
    let _ = now;
}

#[test]
fn alternating_disjoint_updates_and_pointer_only_frames_stay_complete_and_oracle_equal() {
    let orn = ornaments_cfg(OrnamentTheme::Moss, 150, 125);
    let (mut live, left) = OracleLive::new(with_ornaments(orn, classic()));
    live.desk.wm.set_geometry(left, Rectangle::from_coords(80, 80, 400, 300));
    let right = live.desk.alloc_term_window(Some(Rectangle::from_coords(620, 420, 940, 680)));
    live.desk.apply_shell_output(left, "term% left 0\n");
    live.desk.apply_shell_output(right, "term% right 0\n");
    let base = 130_000u64;
    live.sync_ornaments(base);
    let (mut now, _) = live.advance_until_art(base, 400);
    for _ in 0..400 {
        if !live.quads(left).is_empty() && !live.quads(right).is_empty() {
            break;
        }
        let deadline = live.ornament_deadline().expect("growing deadline");
        now = deadline;
        live.sync_ornaments(now);
    }
    assert!(!live.quads(left).is_empty());
    assert!(!live.quads(right).is_empty());
    live.step("initial art", FAR);
    let mut pointer_at = FAR;
    for round in 1..=3 {
        let (target, text) = if round % 2 == 1 {
            (left, format!("term% left {round}\n"))
        } else {
            (right, format!("term% right {round}\n"))
        };
        live.desk.apply_shell_output(target, &text);
        live.surface.log.clear();
        live.step(&format!("disjoint content {round}"), pointer_at);
        assert_scheduled_full_scene(&live.surface.log, SCREEN, "disjoint content frame");

        pointer_at = if round % 2 == 1 {
            Point::new(200, 150)
        } else {
            Point::new(700, 500)
        };
        live.surface.log.clear();
        live.step("pointer-only move", pointer_at);
        assert_scheduled_full_scene(&live.surface.log, SCREEN, "pointer-only frame");

        let Some(deadline) = live.ornament_deadline() else { break };
        now = deadline.max(now);
        let update = live.desk.sync_ornaments(now);
        if update.visual_changed {
            assert!(update.scheduling_bounds.is_some());
            live.surface.log.clear();
            live.step("ornament growth without explicit hint", pointer_at);
            assert_scheduled_full_scene(
                &live.surface.log,
                SCREEN,
                "ornament revision frame",
            );
        } else {
            live.surface.log.clear();
            live.present(pointer_at);
            assert_idle_frame(&live.surface.log, "no-op ornament timeout");
        }
    }
    assert_eq!(live.presenter.perf(&live.renderer).partial_uploads, 0);
    let counts = live.presenter.phase_counts();
    live.surface.log.clear();
    live.present(pointer_at);
    assert_idle_frame(&live.surface.log, "final idle");
    assert_eq!(live.presenter.phase_counts(), counts);
}
