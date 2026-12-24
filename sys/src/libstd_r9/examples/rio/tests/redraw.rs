//! Live-evidence redraw scenarios: after every stacking, focus, close or
//! GUI-exit step, the damage-driven frame must equal a full redraw of the same
//! scene, both on the software surface and through rio's real device packets.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::rc::Rc;

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{ResolvedDesktop, Rgba, ShadowSpec, decode, resolve};
use r9_draw::color::{Color, RGBA32, XRGB32};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_draw::wire;
use r9term_draw::devdraw_srv::DevDrawServer;
use rio::desktop::{
    DeviceSurface, DrawTarget, FullScenePresenter, GuiMode, SceneRenderer, SoftSurface,
    WindowedDesktop, prepare_style,
};
use rio::effects::px;
use rio::wallpaper::FsAssets;
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 1024, 768);
const FAR: Point = Point::new(1010, 5);
const EXAMPLE: &[u8] = include_bytes!("../../../../lib/r9-desktop-config/fixtures/example-dark.cfg");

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
        shadow: Some(ShadowSpec { offset_x: 6, offset_y: 6, radius: 4, spread: 2, color: Rgba { r: 0, g: 0, b: 0, a: 90 } }),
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

/// One desktop presented incrementally, step after step, on one surface.
struct Live {
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    surface: SoftSurface,
    presenter: FullScenePresenter,
    resolved: ResolvedDesktop,
}

impl Live {
    fn new(resolved: ResolvedDesktop) -> (Self, WinId) {
        let prepared = prepare_style(&resolved, &StdFontSource);
        let (desk, startup) = WindowedDesktop::with_style(SCREEN, prepared.style);
        let renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        let live = Live {
            desk,
            renderer,
            surface: SoftSurface::new(SCREEN),
            presenter: FullScenePresenter::new(GuiMode::Composite),
            resolved,
        };
        (live, startup)
    }

    /// Mark `id` as a live GUI window whose client drew `image` over its publication rect.
    fn gui(&mut self, id: WinId) {
        self.desk.terms.get_mut(&id).unwrap().gui_active = true;
        let publish = self.desk.geometry(id).unwrap().publish().unwrap();
        self.surface.set_gui(id, publish, gradient(publish));
    }

    fn present(&mut self) {
        self.presenter.present(&mut self.surface, &mut self.renderer, &self.desk, FAR).unwrap();
    }

    /// A from-scratch presenter on a fresh surface with the same GUI images.
    fn full(&self) -> SoftSurface {
        let mut oracle = SoftSurface::new(SCREEN);
        for (&id, term) in &self.desk.terms {
            if term.gui_active
                && let (Some(img), Some(publish)) =
                    (self.surface.gui_image(id), self.desk.geometry(id).and_then(|g| g.publish()))
            {
                oracle.set_gui(id, publish, img.clone());
            }
        }
        let font = prepare_style(&self.resolved, &StdFontSource).font;
        let mut renderer = SceneRenderer::new(FsAssets, font, &self.desk.style.theme);
        FullScenePresenter::new(GuiMode::Composite).present(&mut oracle, &mut renderer, &self.desk, FAR).unwrap();
        oracle
    }

    /// Present, then every visible pixel (pointer aside) equals a full redraw.
    fn step(&mut self, what: &str) {
        self.present();
        let oracle = self.full();
        let w = SCREEN.dx() as usize;
        let pointer = Rectangle::from_coords(FAR.x, FAR.y, FAR.x + 16, FAR.y + 16);
        let bad: Vec<(usize, usize)> = (0..oracle.screen.pixels.len())
            .filter(|&i| !pointer.contains(Point::new((i % w) as i32, (i / w) as i32)))
            .filter(|&i| oracle.screen.pixels[i] != self.surface.screen.pixels[i])
            .map(|i| (i % w, i / w))
            .collect();
        assert!(bad.is_empty(), "{what}: {} pixels differ from a full redraw, first at {:?}", bad.len(), bad.first());
        assert!(oracle.retained.pixels == self.surface.retained.pixels, "{what}: retained frame differs");
    }

    fn at(&self, x: i32, y: i32) -> Px {
        self.surface.screen.pixels[(y * SCREEN.dx() + x) as usize]
    }
}

/// iter3: three overlapping windows, focus moved round them by clicks; the
/// lower halves (below y=255) are redrawn like the upper.
#[test]
fn three_windows_focus_changes_match_a_full_redraw() {
    for resolved in [classic(), shadowed(), example()] {
        let (mut live, startup) = Live::new(resolved);
        live.desk.wm.set_geometry(startup, Rectangle::from_coords(64, 64, 678, 524));
        live.desk.apply_shell_output(startup, "term% r9ev e001 probe\n");
        let second = live.desk.alloc_term_window(Some(Rectangle::from_coords(85, 77, 767, 537)));
        live.desk.apply_shell_output(second, "term% ls\nlib\nbin\n");
        let reader = live.desk.alloc_term_window(Some(Rectangle::from_coords(716, 422, 1004, 748)));
        live.step("three windows");

        click(&mut live.desk, 100, 400);
        assert_eq!(live.desk.wm.focused(), Some(second));
        live.step("second focused");
        click(&mut live.desk, 70, 300);
        assert_eq!(live.desk.wm.focused(), Some(startup));
        live.step("startup focused");
        click(&mut live.desk, 900, 700);
        assert_eq!(live.desk.wm.focused(), Some(reader));
        live.step("reader focused");
        click(&mut live.desk, 400, 500);
        assert_eq!(live.desk.wm.focused(), Some(startup));
        live.step("startup focused again");

        let body = px(live.desk.style.theme.window_background(true));
        let border = px(live.desk.style.theme.border(true));
        assert_ne!(body, border);
        // Below row 255: the focused startup window's frame is on screen.
        assert_eq!(live.at(64, 400), border, "left border at y=400");
        assert_eq!(live.at(300, 522), border, "bottom border at y=522");
    }
}

/// iter5: a GUI window raised over a shell, then lowered and closed; the
/// shell strip it uncovers, and the background, are repainted every time.
#[test]
fn gui_window_raised_lowered_and_closed_over_a_shell() {
    for resolved in [classic(), shadowed(), example()] {
        let (mut live, shell) = Live::new(resolved);
        live.desk.wm.set_geometry(shell, Rectangle::from_coords(160, 108, 1440 - 500, 756 - 100));
        let long = "term% r9ev e048 rebuild switch --apply --config /cfg/r9/configuration.nix --arch aarch64\n";
        live.desk.apply_shell_output(shell, &long.repeat(6));
        let gui = live.desk.alloc_term_window(Some(Rectangle::from_coords(64, 64, 700, 500)));
        live.gui(gui);
        live.desk.wm.lower(gui);
        live.step("gui below shell");

        live.desk.wm.focus_and_raise(gui);
        live.step("gui raised");
        live.desk.wm.focus_and_raise(shell);
        live.step("shell raised");
        live.desk.wm.focus_and_raise(gui);
        live.step("gui raised again");
        live.desk.wm.lower(gui);
        live.step("gui lowered");
        live.desk.wm.focus_and_raise(gui);
        live.step("gui raised before close");
        live.desk.remove_window(gui);
        live.step("gui closed");
        assert_eq!(live.desk.wm.focused(), Some(shell));
    }
}

/// iter6-acme: acme in a resized window over the startup shell exits; its
/// window drops back to rio's text, and the shell and background stay drawn.
#[test]
fn gui_client_exit_repaints_its_window_and_keeps_the_rest() {
    for resolved in [classic(), example()] {
        let (mut live, startup) = Live::new(resolved);
        live.desk.wm.set_geometry(startup, Rectangle::from_coords(85, 77, 767, 537));
        live.desk.apply_shell_output(startup, "term% r9ev e009 wins\n");
        let acme = live.desk.alloc_term_window(Some(Rectangle::from_coords(64, 64, 678, 524)));
        live.gui(acme);
        live.step("acme up");
        live.desk.wm.set_geometry(acme, Rectangle::from_coords(64, 64, 737, 588));
        let publish = live.desk.geometry(acme).unwrap().publish().unwrap();
        live.surface.set_gui(acme, publish, Image::filled(publish.dx() as u32, publish.dy() as u32, Px::WHITE));
        live.step("acme resized");

        live.desk.terms.get_mut(&acme).unwrap().gui_active = false;
        live.desk.apply_shell_output(acme, "term% ");
        live.step("acme exited");
        // 18-acme-exited.png showed these black: neither is ever black here.
        let black = Px::rgba(0, 0, 0, 255);
        assert_ne!(live.at(900, 700), black, "background");
        assert_ne!(live.at(750, 300), black, "startup body strip");

        live.desk.remove_window(acme);
        live.step("acme window closed");
        assert_ne!(live.at(300, 300), black, "startup body");
    }
}

#[derive(Clone, Default)]
struct Wire(Rc<RefCell<Vec<u8>>>);

impl DrawTransport for Wire {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

/// The oracle numbers an id-0 alloc itself, so the screen lives here.
const SCREEN_ID: u32 = 0x7000_0000;

fn replay(wire: &Wire, server: &mut DevDrawServer) {
    let bytes = std::mem::take(&mut *wire.0.borrow_mut());
    let mut rest = &bytes[..];
    while let Some(&op) = rest.first() {
        let le = |at: usize| i32::from_le_bytes(rest[at..at + 4].try_into().unwrap());
        let len = match op {
            b'b' => 51,
            b'd' => 45,
            b'O' => 2,
            b'f' => 5,
            b'v' => 1,
            b'y' => 21 + 4 * ((le(13) - le(5)) * (le(17) - le(9))) as usize,
            other => panic!("unexpected opcode {:?}", other as char),
        };
        let mut packet = rest[..len].to_vec();
        if op == b'd' {
            for at in [1, 5] {
                if le(at) == 0 {
                    packet[at..at + 4].copy_from_slice(&SCREEN_ID.to_le_bytes());
                }
            }
        }
        server.apply(&packet).unwrap();
        rest = &rest[len..];
    }
}

/// The same desktop through rio's device packets into the libmemdraw oracle:
/// after each step the oracle's screen equals the software screen.
struct Device {
    display: Display<Wire>,
    wire: Wire,
    server: DevDrawServer,
    device: DeviceSurface,
    renderer: SceneRenderer<FsAssets>,
    presenter: FullScenePresenter,
    gui: BTreeMap<WinId, r9_draw::Image>,
}

impl Device {
    fn new(live: &Live) -> Self {
        let wire = Wire::default();
        let mut server = DevDrawServer::new();
        server.apply(&wire::encode_alloc(SCREEN_ID, 0, XRGB32, false, SCREEN, SCREEN, Color::BLACK.0)).unwrap();
        let mut display = Display::new(wire.clone(), SCREEN, XRGB32);
        let device = DeviceSurface::new(&mut display, SCREEN).unwrap();
        let font = prepare_style(&live.resolved, &StdFontSource).font;
        let renderer = SceneRenderer::new(FsAssets, font, &live.desk.style.theme);
        Device { display, wire, server, device, renderer, presenter: FullScenePresenter::new(GuiMode::Composite), gui: BTreeMap::new() }
    }

    /// Mirror the software surface's GUI images (reallocated on a size change, as rio does).
    fn sync(&mut self, live: &Live) {
        self.gui.retain(|id, _| live.desk.terms.get(id).is_some_and(|t| t.gui_active));
        for (&id, term) in &live.desk.terms {
            let Some(publish) = live.desk.geometry(id).and_then(|g| g.publish()) else { continue };
            if !term.gui_active || self.gui.get(&id).is_some_and(|img| img.rect() == publish) {
                continue;
            }
            let src = live.surface.gui_image(id).unwrap();
            let mut img = self.display.alloc_image(publish, RGBA32, false, Color::WHITE).unwrap();
            img.load_rgba(publish, &src.wire_rgba()).unwrap();
            self.gui.insert(id, img);
        }
    }

    fn step(&mut self, live: &Live, what: &str) {
        self.sync(live);
        let gui = self.gui.iter().map(|(&id, img)| (id, img)).collect();
        let mut target = DrawTarget::new(&mut self.device, &mut self.display, gui);
        self.presenter.present(&mut target, &mut self.renderer, &live.desk, FAR).unwrap();
        replay(&self.wire, &mut self.server);
        let got = &self.server.image(SCREEN_ID).unwrap().pixels;
        let want = &live.surface.screen.pixels;
        let w = SCREEN.dx() as usize;
        let mut bad = 0;
        let mut first = None;
        for (i, (g, s)) in got.chunks_exact(4).zip(want).enumerate() {
            let d = [g[0].abs_diff(s.r), g[1].abs_diff(s.g), g[2].abs_diff(s.b)].into_iter().max().unwrap();
            if d > 2 {
                bad += 1;
                first.get_or_insert((i % w, i / w, [g[0], g[1], g[2]], *s));
            }
        }
        assert_eq!(bad, 0, "{what}: {bad} device pixels differ from the software screen, first {first:?}");
    }
}

/// Each scenario through the device path: rio's packets repaint the whole
/// exposed region, including rows below 255, on a libmemdraw screen.
#[test]
fn device_packets_repaint_exposed_regions_like_the_software_surface() {
    let (mut live, startup) = Live::new(shadowed());
    live.desk.wm.set_geometry(startup, Rectangle::from_coords(85, 77, 767, 537));
    live.desk.apply_shell_output(startup, "term% r9ev e009 wins\n");
    let shell = live.desk.alloc_term_window(Some(Rectangle::from_coords(64, 64, 678, 524)));
    live.desk.apply_shell_output(shell, "term% ls\nlib\nbin\n");
    let gui = live.desk.alloc_term_window(Some(Rectangle::from_coords(300, 300, 1004, 748)));
    live.gui(gui);
    let mut dev = Device::new(&live);
    let step = |live: &mut Live, dev: &mut Device, what: &str| {
        live.step(what);
        dev.step(live, what);
    };
    step(&mut live, &mut dev, "three windows, gui on top");
    click(&mut live.desk, 100, 100);
    step(&mut live, &mut dev, "shell raised over gui");
    click(&mut live.desk, 760, 200);
    step(&mut live, &mut dev, "startup raised");
    live.desk.wm.focus_and_raise(gui);
    step(&mut live, &mut dev, "gui raised");
    live.desk.wm.set_geometry(gui, Rectangle::from_coords(250, 280, 1004, 760));
    let publish = live.desk.geometry(gui).unwrap().publish().unwrap();
    live.surface.set_gui(gui, publish, Image::filled(publish.dx() as u32, publish.dy() as u32, Px::WHITE));
    step(&mut live, &mut dev, "gui resized");
    live.desk.terms.get_mut(&gui).unwrap().gui_active = false;
    live.desk.apply_shell_output(gui, "term% ");
    step(&mut live, &mut dev, "gui client exited");
    live.desk.remove_window(gui);
    step(&mut live, &mut dev, "gui window closed");
}
