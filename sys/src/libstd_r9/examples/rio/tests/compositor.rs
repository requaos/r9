//! Live presentation: mixed shell/GUI frames composited in Z order through
//! the [`Surface`] operations, damage regions, the B2 composite probe and the
//! performance counters.

use std::cell::Cell;
use std::io::{self, Read};
use std::rc::Rc;

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{Fit, ResolvedDesktop, Rgba, ShadowSpec, WallpaperSpec};
use r9_draw::damage::DrawFiles;
use r9_draw::display::Display;
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_draw::wire::{DrawCtl, encode_damage_rect};
use r9_draw::RGBA32;
use rio::desktop::{
    Composite, FullScenePresenter, GuiMode, PerfCounters, SceneRenderer, SoftSurface, SurfaceOp,
    WindowedDesktop, prepare_style, prepare_style_with, start_composite,
};
use rio::effects::{px, scale_alpha};
use rio::wallpaper::{AssetSource, FsAssets};
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 480, 320);
const MAGENTA: Px = Px::rgba(255, 0, 255, 255);

fn mouse(x: i32, y: i32, buttons: i32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec: 1, resized: false }
}

struct Mixed {
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    surface: SoftSurface,
    presenter: FullScenePresenter,
    gui: WinId,
    shell: WinId,
}

/// A GUI window below a focused shell window that overlaps it.
fn mixed(resolved: ResolvedDesktop, mode: GuiMode, shell_rect: Rectangle, gui_fill: Option<Px>) -> Mixed {
    let prepared = prepare_style(&resolved, &StdFontSource);
    let (mut desk, first) = WindowedDesktop::with_style(SCREEN, prepared.style);
    desk.wm.hide_window(first);
    let gui = desk.alloc_term_window(Some(Rectangle::from_coords(40, 40, 300, 240)));
    desk.terms.get_mut(&gui).unwrap().gui_active = true;
    let shell = desk.alloc_term_window(Some(shell_rect));
    let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
    let mut surface = SoftSurface::new(SCREEN);
    let publish = desk.geometry(gui).unwrap().publish().unwrap();
    let fill = gui_fill.unwrap_or_else(|| px(desk.style.theme.window_background(false)));
    surface.set_gui(gui, publish, Image::filled(publish.dx() as u32, publish.dy() as u32, fill));
    Mixed { desk, renderer, surface, presenter: FullScenePresenter::new(mode), gui, shell }
}

impl Mixed {
    fn present(&mut self, at: Point) {
        self.presenter.present(&mut self.surface, &mut self.renderer, &self.desk, at).unwrap();
    }

    fn at(&self, x: i32, y: i32) -> Px {
        self.surface.retained.pixels[(y as u32 * self.surface.retained.width + x as u32) as usize]
    }

    fn perf(&self) -> PerfCounters {
        self.presenter.perf(&self.renderer)
    }
}

fn near(a: Px, b: Px) -> bool {
    [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)].iter().all(|&(x, y)| x.abs_diff(y) <= 2)
}

const FAR: Point = Point::new(470, 5);

#[test]
fn lower_gui_never_paints_over_a_higher_shell_or_menu() {
    let mut m = mixed(ResolvedDesktop::default(), GuiMode::Composite, Rectangle::from_coords(200, 120, 460, 300), Some(MAGENTA));
    m.present(FAR);
    let publish = m.desk.geometry(m.gui).unwrap().publish().unwrap();
    let upper = m.desk.wm.window(m.shell).unwrap().rect;
    for y in publish.min.y..publish.max.y {
        for x in publish.min.x..publish.max.x {
            let covered = upper.contains(Point::new(x, y));
            assert_eq!(m.at(x, y) == MAGENTA, !covered, "at {x},{y}");
        }
    }
    // Ops run in Z order: base, then the GUI image, then the shell layer above it; pointer last.
    let ops = &m.surface.log;
    let gui_at = ops.iter().position(|o| matches!(o, SurfaceOp::Gui { .. })).unwrap();
    assert!(matches!(ops[0], SurfaceOp::Upload { blend: false, .. }));
    assert!(ops[gui_at + 1..].iter().any(|o| matches!(o, SurfaceOp::Upload { blend: true, .. })));
    assert!(matches!(ops.last(), Some(SurfaceOp::Pointer(_))));

    m.desk.handle_mouse(mouse(60, 60, 4));
    let menu = m.desk.menu.as_ref().unwrap().rect();
    assert!(menu.intersect(publish).is_some());
    m.surface.log.clear();
    m.present(FAR);
    assert!(
        m.surface.log.iter().any(|o| matches!(o, SurfaceOp::Upload { rect, .. } if *rect == SCREEN)),
        "menu change schedules a complete full-screen upload"
    );
    assert!(
        m.surface.log.iter().any(|o| matches!(o, SurfaceOp::Show(rect) if *rect == SCREEN)),
        "menu change flips the complete screen once"
    );
    for y in menu.min.y..menu.max.y {
        for x in menu.min.x..menu.max.x {
            assert_ne!(m.at(x, y), MAGENTA, "menu pixel {x},{y}");
        }
    }
}

#[test]
fn mixed_frame_matches_the_software_oracle_with_shadows_and_translucency() {
    let resolved = ResolvedDesktop {
        shadow: Some(ShadowSpec { offset_x: 6, offset_y: 6, radius: 4, spread: 2, color: Rgba { r: 0, g: 0, b: 0, a: 160 } }),
        opacity_focused: 70,
        opacity_unfocused: 100,
        ..ResolvedDesktop::default()
    };
    // GUI pixels equal to the body colour make the software render an exact oracle.
    let mut m = mixed(resolved, GuiMode::Composite, Rectangle::from_coords(100, 100, 220, 180), None);
    m.present(FAR);
    let mut oracle = Image::new(1, 1);
    m.renderer.render(&mut oracle, &m.desk);
    for (i, (a, b)) in m.surface.retained.pixels.iter().zip(&oracle.pixels).enumerate() {
        assert!(near(*a, *b), "pixel {i}: {a:?} vs {b:?}");
    }
}

#[test]
fn upper_shadow_stays_visible_over_a_gui_window() {
    let resolved = ResolvedDesktop {
        shadow: Some(ShadowSpec { offset_x: 6, offset_y: 6, radius: 0, spread: 0, color: Rgba { r: 0, g: 0, b: 0, a: 128 } }),
        ..ResolvedDesktop::default()
    };
    let mut m = mixed(resolved, GuiMode::Composite, Rectangle::from_coords(100, 100, 200, 180), Some(MAGENTA));
    m.present(FAR);
    // Right of the upper window, inside its offset shadow and the GUI publication.
    let upper = m.desk.wm.window(m.shell).unwrap().rect;
    let at = Point::new(upper.max.x + 3, upper.min.y + 30);
    assert!(m.desk.geometry(m.gui).unwrap().publish().unwrap().contains(at));
    let p = m.at(at.x, at.y);
    assert!(near(p, MAGENTA.over(Px::rgba(0, 0, 0, 128))), "{p:?}");
    assert_eq!(m.at(290, 230), MAGENTA);

    // The context menu casts the same drop shadow over the GUI client below it.
    m.desk.handle_mouse(mouse(60, 60, 4));
    let menu = m.desk.menu.as_ref().unwrap().rect();
    m.present(FAR);
    let cast = Point::new(menu.max.x + 3, menu.min.y + 10);
    assert!(m.desk.geometry(m.gui).unwrap().publish().unwrap().contains(cast));
    assert!(!menu.contains(cast));
    let p = m.at(cast.x, cast.y);
    assert!(near(p, MAGENTA.over(Px::rgba(0, 0, 0, 128))), "menu shadow {p:?}");
    assert_eq!(m.at(menu.max.x + 9, menu.min.y + 10), MAGENTA);
}

#[test]
fn translucent_shell_blends_over_live_gui_content_when_composite_is_enabled() {
    let resolved = ResolvedDesktop { opacity_focused: 50, ..ResolvedDesktop::default() };
    let mut m = mixed(resolved, GuiMode::Composite, Rectangle::from_coords(200, 120, 460, 300), Some(MAGENTA));
    m.present(FAR);
    let bg = px(m.desk.style.theme.window_background(true));
    let want = MAGENTA.over(bg.with_alpha(scale_alpha(bg.a, 50)));
    assert!(near(m.at(290, 230), want), "{:?} vs {want:?}", m.at(290, 230));
}

#[test]
fn gui_opacity_needs_composite_and_legacy_keeps_opaque_named_images() {
    let resolved = ResolvedDesktop { opacity_unfocused: 50, ..ResolvedDesktop::default() };
    let rect = Rectangle::from_coords(400, 280, 470, 315);
    let mut live = mixed(resolved.clone(), GuiMode::Composite, rect, Some(MAGENTA));
    live.present(FAR);
    let mut legacy = mixed(resolved, GuiMode::Legacy, rect, Some(MAGENTA));
    legacy.present(FAR);
    assert_eq!(legacy.at(100, 100), MAGENTA);
    assert_ne!(live.at(100, 100), MAGENTA);
    assert!(legacy.surface.log.iter().any(|o| matches!(o, SurfaceOp::Gui { opacity: 100, .. })));
    assert!(live.surface.log.iter().any(|o| matches!(o, SurfaceOp::Gui { opacity: 50, .. })));
}

// ---- B2 probe and damage polling ----

struct FakeFiles {
    refuse: bool,
    reads: Rc<Cell<u32>>,
    damage: Vec<u8>,
}

struct Damage {
    reads: Rc<Cell<u32>>,
    data: io::Cursor<Vec<u8>>,
}

impl Read for Damage {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reads.set(self.reads.get() + 1);
        self.data.read(buf)
    }
}

impl DrawFiles for FakeFiles {
    fn open_damage(&mut self, _client: u32) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(Damage { reads: self.reads.clone(), data: io::Cursor::new(self.damage.clone()) }))
    }

    fn write_ctl(&mut self, _client: u32, bytes: &[u8]) -> io::Result<()> {
        assert_eq!(bytes, b"composite on\n");
        if self.refuse { Err(io::Error::other("unknown ctl verb")) } else { Ok(()) }
    }

    fn read_ctl(&mut self, _client: u32) -> io::Result<DrawCtl> {
        Err(io::Error::other("the compositor never re-reads ctl"))
    }
}

fn display(files: FakeFiles) -> Display<Vec<u8>> {
    let ctl = DrawCtl { client_id: 7, image_id: 0, channel: RGBA32, replicated: false, rect: SCREEN, clipr: SCREEN };
    let mut d = Display::from_ctl(Vec::new(), ctl);
    d.set_draw_files(files);
    d
}

#[test]
fn unsupported_kernel_keeps_legacy_presentation_with_one_diagnostic() {
    let reads = Rc::new(Cell::new(0));
    let d = display(FakeFiles { refuse: true, reads: reads.clone(), damage: Vec::new() });
    let (mut composite, diagnostic) = start_composite(&d);
    assert!(matches!(composite, Composite::Unsupported));
    assert_eq!(composite.mode(), GuiMode::Legacy);
    assert!(diagnostic.unwrap().contains("degraded GUI effects"));
    assert_eq!(composite.deadline(true), None);
    for now in 0..100 {
        assert!(composite.poll(now, true).is_empty());
    }
    assert_eq!(reads.get(), 0);
}

#[test]
fn damage_is_polled_at_most_once_per_frame_and_only_with_gui_windows() {
    let reads = Rc::new(Cell::new(0));
    let rect = Rectangle::from_coords(50, 60, 70, 90);
    let d = display(FakeFiles { refuse: false, reads: reads.clone(), damage: encode_damage_rect(rect).to_vec() });
    let (mut composite, diagnostic) = start_composite(&d);
    assert!(diagnostic.is_none());
    assert_eq!(composite.mode(), GuiMode::Composite);

    assert_eq!(composite.deadline(false), None, "no wakeups without GUI clients");
    for now in 0..100 {
        assert!(composite.poll(now, false).is_empty());
    }
    assert_eq!(reads.get(), 0);

    let mut got = Vec::new();
    let mut polls = 0;
    for now in 1000..1100 {
        let before = reads.get();
        got.extend(composite.poll(now, true));
        polls += u32::from(reads.get() > before);
        assert!(composite.deadline(true).is_some_and(|d| d > now));
    }
    assert_eq!(got, [rect]);
    assert!(polls <= 100 / 16 + 1, "{polls} polls in 100 ms");
    assert!(polls >= 100 / 16, "{polls} polls in 100 ms");
}

#[test]
fn b2_damage_schedules_a_complete_frame_in_z_order() {
    let mut m = mixed(ResolvedDesktop::default(), GuiMode::Composite, Rectangle::from_coords(200, 120, 460, 300), Some(MAGENTA));
    m.present(FAR);
    let base = m.perf();
    m.surface.log.clear();
    let damage = Rectangle::from_coords(180, 100, 240, 160);
    let publish = m.desk.geometry(m.gui).unwrap().publish().unwrap();
    m.presenter.invalidate(damage);
    m.present(FAR);
    let d = m.perf().since(&base);
    assert_eq!((d.partial_uploads, d.gui_draws), (0, 1));
    assert_eq!(d.full_uploads, 2, "base upload plus complete overlay layer for the higher shell");
    assert!(d.upload_pixels >= (SCREEN.dx() * SCREEN.dy()) as u64, "{d:?}");
    let uploads: Vec<(Rectangle, bool)> = m
        .surface
        .log
        .iter()
        .filter_map(|o| match o {
            SurfaceOp::Upload { rect, blend } => Some((*rect, *blend)),
            _ => None,
        })
        .collect();
    assert_eq!(uploads[0], (SCREEN, false), "complete base upload first");
    assert!(uploads.iter().all(|(rect, _)| *rect == SCREEN), "{uploads:?}");
    assert!(uploads[1..].iter().all(|(_, blend)| *blend), "{uploads:?}");
    assert!(m.surface.log.iter().all(|o| match o {
        SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) => *rect == SCREEN,
        SurfaceOp::Gui { rect, .. } => *rect == publish,
        SurfaceOp::Pointer(_) => true,
    }));
    let upper = m.desk.wm.window(m.shell).unwrap().rect;
    assert_ne!(m.at(upper.min.x + 10, upper.min.y + 10), MAGENTA);
}

// ---- performance gate ----

fn wallpaper_bytes() -> Vec<u8> {
    let mut ppm = b"P6 3 2 255\n".to_vec();
    ppm.extend([10u8, 200, 30].repeat(6));
    ppm
}

struct Mem(Vec<u8>);

impl AssetSource for Mem {
    fn read_bounded(&self, _: &str, _: usize) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
}

#[test]
fn identical_frames_do_no_decode_rescale_or_shadow_work() {
    let resolved = ResolvedDesktop {
        shadow: Some(ShadowSpec { offset_x: 4, offset_y: 4, radius: 6, spread: 0, color: Rgba { r: 0, g: 0, b: 0, a: 120 } }),
        wallpaper: Some(WallpaperSpec { path: "/lib/w.ppm".into(), fit: Fit::Cover }),
        ..ResolvedDesktop::default()
    };
    let prepared = prepare_style_with(&resolved, &StdFontSource, &Mem(wallpaper_bytes()), Some((480, 320)));
    let mut m = mixed(resolved, GuiMode::Composite, Rectangle::from_coords(200, 120, 460, 300), Some(MAGENTA));
    m.renderer.install_wallpaper(prepared.wallpaper.unwrap());
    m.present(FAR);
    let warm = m.perf();
    for _ in 0..200 {
        m.presenter.invalidate_all();
        m.present(FAR);
    }
    let d = m.perf().since(&warm);
    eprintln!("200 forced identical frames: {d:?}");
    assert_eq!(d.frames, 200);
    assert_eq!((d.wallpaper_decodes, d.wallpaper_rescales, d.shadow_builds), (0, 0, 0));

    let idle = m.perf();
    for _ in 0..200 {
        m.present(FAR);
    }
    let d = m.perf().since(&idle);
    eprintln!("200 unchanged frames: {d:?}");
    assert_eq!((d.full_uploads, d.partial_uploads, d.gui_draws, d.blends), (0, 0, 0, 0));
}

#[test]
fn classic_opaque_path_and_cursor_moves_present_complete_frames() {
    let prepared = prepare_style(&ResolvedDesktop::default(), &StdFontSource);
    let (desk, _) = WindowedDesktop::with_style(SCREEN, prepared.style);
    let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
    let mut surface = SoftSurface::new(SCREEN);
    let mut presenter = FullScenePresenter::new(GuiMode::Composite);
    presenter.present(&mut surface, &mut renderer, &desk, FAR).unwrap();
    let first = presenter.perf(&renderer);
    assert_eq!((first.full_uploads, first.scratch_allocs, first.blends), (1, 0, 0));
    for _ in 0..200 {
        presenter.invalidate_all();
        presenter.present(&mut surface, &mut renderer, &desk, FAR).unwrap();
    }
    let d = presenter.perf(&renderer).since(&first);
    eprintln!("classic 200 forced frames: {d:?}");
    assert_eq!((d.partial_uploads, d.scratch_allocs, d.blends, d.shadow_builds), (0, 0, 0, 0));

    let before = presenter.perf(&renderer);
    surface.log.clear();
    presenter.present(&mut surface, &mut renderer, &desk, Point::new(100, 100)).unwrap();
    let d = presenter.perf(&renderer).since(&before);
    eprintln!("cursor-only move: {d:?}");
    assert_eq!((d.full_uploads, d.partial_uploads, d.cursor_moves), (1, 0, 1));
    assert!(
        matches!(
            surface.log.as_slice(),
            [
                SurfaceOp::Upload { rect: SCREEN, blend: false },
                SurfaceOp::Show(SCREEN),
                SurfaceOp::Pointer(p)
            ] if *p == Point::new(100, 100)
        ),
        "pointer-only move presents one complete frame: {:?}",
        surface.log
    );
    // The pointer is on screen but never in the retained frame.
    assert_ne!(surface.screen.pixels[100 * 480 + 100], surface.retained.pixels[100 * 480 + 100]);
}

#[test]
fn moving_a_window_repaints_the_complete_frame() {
    let mut m = mixed(ResolvedDesktop::default(), GuiMode::Composite, Rectangle::from_coords(200, 120, 300, 200), Some(MAGENTA));
    m.present(FAR);
    let before = m.perf();
    m.surface.log.clear();
    m.desk.wm.set_geometry(m.shell, Rectangle::from_coords(210, 130, 310, 210));
    m.present(FAR);
    let d = m.perf().since(&before);
    assert_eq!(d.partial_uploads, 0);
    assert!(d.full_uploads >= 1);
    assert!(
        m.surface.log.iter().all(|o| match o {
            SurfaceOp::Upload { rect, .. } | SurfaceOp::Show(rect) => *rect == SCREEN,
            SurfaceOp::Gui { .. } | SurfaceOp::Pointer(_) => true,
        }),
        "complete-frame ops only: {:?}",
        m.surface.log
    );
    assert!(
        m.surface.log.iter().filter(|o| matches!(o, SurfaceOp::Show(_))).count() == 1,
        "one complete flip per scheduled frame"
    );
    let mut oracle = SoftSurface::new(SCREEN);
    oracle.set_gui(m.gui, m.desk.geometry(m.gui).unwrap().publish().unwrap(), m.surface.gui_image(m.gui).unwrap().clone());
    FullScenePresenter::new(GuiMode::Composite).present(&mut oracle, &mut m.renderer, &m.desk, FAR).unwrap();
    assert!(oracle.retained.pixels == m.surface.retained.pixels, "scheduled frame equals a full redraw");
}

#[derive(Clone, Default)]
struct Wire(Rc<std::cell::RefCell<Vec<u8>>>);

impl r9_draw::display::DrawTransport for Wire {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

fn le(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// The clip devdraw ends up with for each image: canonical draw(3) `'b'`
/// (R at 15, clipR at 31, colour at 47), clipR intersected with R as for a non-replicated image.
fn devdraw_clips(mut b: &[u8]) -> Vec<(u32, Rectangle)> {
    let mut out: Vec<(u32, Rectangle)> = Vec::new();
    let rect = |b: &[u8], at: usize| Rectangle::from_coords(le(b, at), le(b, at + 4), le(b, at + 8), le(b, at + 12));
    while let Some(&op) = b.first() {
        let len = match op {
            b'b' => {
                assert_eq!(b[14], 0, "frame images are not replicated");
                let r = rect(b, 15).intersect(rect(b, 31)).unwrap_or_default();
                out.push((le(b, 1) as u32, r));
                51
            }
            b'v' => 1,
            other => panic!("unexpected opcode {other}"),
        };
        b = &b[len..];
    }
    out
}

#[test]
fn frame_images_accept_draws_over_the_whole_screen() {
    let screen = Rectangle::from_coords(0, 0, 1024, 768);
    let wire = Wire::default();
    let mut d = Display::new(wire.clone(), screen, RGBA32);
    let _retained = d.alloc_image(screen, RGBA32, false, r9_draw::Color::BLACK).unwrap();
    let _layer = d.alloc_image(screen, RGBA32, false, r9_draw::Color::TRANSPARENT).unwrap();
    d.flush().unwrap();
    let clips = devdraw_clips(&wire.0.borrow());
    assert_eq!(clips.len(), 2);
    for (id, clip) in clips {
        assert_eq!(clip, screen, "image {id}: draws into it are clipped to {clip:?}");
    }
}

/// The live-evidence layout at 1024x768: startup window, focused shell, then a
/// GUI reader on top; clicking the shell raises it above the GUI window.
#[test]
fn raising_a_shell_above_a_gui_window_repaints_its_whole_extent() {
    let screen = Rectangle::from_coords(0, 0, 1024, 768);
    let resolved = ResolvedDesktop {
        shadow: Some(ShadowSpec { offset_x: 6, offset_y: 6, radius: 4, spread: 2, color: Rgba { r: 0, g: 0, b: 0, a: 90 } }),
        opacity_focused: 92,
        opacity_unfocused: 80,
        ..ResolvedDesktop::default()
    };
    let prepared = prepare_style(&resolved, &StdFontSource);
    let (mut desk, startup) = WindowedDesktop::with_style(screen, prepared.style);
    desk.wm.set_geometry(startup, Rectangle::from_coords(85, 77, 767, 537));
    let shell = desk.alloc_term_window(Some(Rectangle::from_coords(64, 64, 678, 524)));
    desk.apply_shell_output(shell, "term% ls\nlib\nbin\n");
    let reader = desk.alloc_term_window(Some(Rectangle::from_coords(716, 422, 1004, 748)));
    desk.terms.get_mut(&reader).unwrap().gui_active = true;
    let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
    let mut surface = SoftSurface::new(screen);
    let publish = desk.geometry(reader).unwrap().publish().unwrap();
    surface.set_gui(reader, publish, Image::filled(publish.dx() as u32, publish.dy() as u32, Px::TRANSPARENT));
    let mut presenter = FullScenePresenter::new(GuiMode::Composite);
    let far = Point::new(1010, 5);
    presenter.present(&mut surface, &mut renderer, &desk, far).unwrap();

    desk.handle_mouse(mouse(164, 164, 1));
    desk.handle_mouse(mouse(164, 164, 0));
    assert_eq!(desk.wm.focused(), Some(shell));
    presenter.present(&mut surface, &mut renderer, &desk, far).unwrap();

    let mut oracle = SoftSurface::new(screen);
    oracle.set_gui(reader, publish, surface.gui_image(reader).unwrap().clone());
    FullScenePresenter::new(GuiMode::Composite).present(&mut oracle, &mut renderer, &desk, far).unwrap();
    let w = screen.dx() as usize;
    let bad: Vec<usize> = (0..surface.retained.pixels.len())
        .filter(|&i| !near(surface.retained.pixels[i], oracle.retained.pixels[i]))
        .collect();
    assert!(bad.is_empty(), "{} pixels differ, first at {:?}", bad.len(), bad.first().map(|i| (i % w, i / w)));
    let border = px(desk.style.theme.border(true));
    assert!(near(surface.retained.pixels[522 * w + 300], border), "{:?}", surface.retained.pixels[522 * w + 300]);
}
