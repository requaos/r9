//! rio's device frames through the libmemdraw-semantics devdraw oracle:
//! translucent layers are premultiplied once at upload, so Plan 9 SoverD
//! reproduces rio's straight-alpha software composite within 1 LSB.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::rc::Rc;

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{ColorRole, Rgba, decode, resolve};
use r9_draw::color::{Color, RGBA32, XRGB32};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::wire;
use r9term_draw::devdraw_srv::DevDrawServer;
use rio::desktop::{
    DeviceSurface, DrawTarget, FullScenePresenter, GuiMode, SceneRenderer, SoftSurface,
    WindowedDesktop, premultiply,
    prepare_style,
};
use rio::wallpaper::FsAssets;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 480, 320);
const EXAMPLE: &[u8] = include_bytes!("../../../../lib/r9-desktop-config/fixtures/example-dark.cfg");

#[derive(Clone, Default)]
struct Wire(Rc<RefCell<Vec<u8>>>);

impl DrawTransport for Wire {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

/// The oracle numbers an id-0 alloc itself, so the screen lives at this id
/// and replayed draws naming image 0 are pointed at it.
const SCREEN_ID: u32 = 0x7000_0000;

/// A display whose packets are replayed into an oracle that holds the screen.
fn oracle_display(screen: Rectangle) -> (Display<Wire>, Wire, DevDrawServer) {
    let wire = Wire::default();
    let mut server = DevDrawServer::new();
    server.apply(&wire::encode_alloc(SCREEN_ID, 0, XRGB32, false, screen, screen, Color::BLACK.0)).unwrap();
    (Display::new(wire.clone(), screen, XRGB32), wire, server)
}

/// Every loaded image here is 32 bits deep (r9-draw's GREY8 opaque mask is never loaded).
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

/// The oracle keeps every image as R,G,B,A bytes, row-major over its rect.
fn read_back(server: &DevDrawServer, id: u32) -> Vec<Px> {
    server.image(id).unwrap().pixels.chunks_exact(4).map(|p| Px::rgba(p[0], p[1], p[2], p[3])).collect()
}

fn delta(a: Px, b: Px) -> u8 {
    [a.r.abs_diff(b.r), a.g.abs_diff(b.g), a.b.abs_diff(b.b)].into_iter().max().unwrap()
}

fn wire_of(pixels: &[Px], pre: bool) -> Vec<u8> {
    pixels.iter().flat_map(|&p| if pre { premultiply(p) } else { [p.r, p.g, p.b, p.a] }).collect()
}

/// `src` over opaque `dst` through the oracle with straight or premultiplied wire bytes.
fn oracle_over(dst: &[Px], src: &[Px], w: i32, pre: bool) -> Vec<Px> {
    let r = Rectangle::from_coords(0, 0, w, dst.len() as i32 / w);
    let (mut display, wire, mut server) = oracle_display(r);
    let mut d = display.alloc_image(r, RGBA32, false, Color::BLACK).unwrap();
    let mut s = display.alloc_image(r, RGBA32, false, Color::TRANSPARENT).unwrap();
    d.load_rgba(r, &wire_of(dst, false)).unwrap();
    s.load_rgba(r, &wire_of(src, pre)).unwrap();
    d.draw(r, &s, None, r.min).unwrap();
    display.flush().unwrap();
    replay(&wire, &mut server);
    read_back(&server, d.id())
}

#[test]
fn premultiply_rounds_like_memdraw_mul() {
    assert_eq!(premultiply(Px::rgba(0xFF, 0, 0, 0x80)), [0x80, 0, 0, 0x80]);
    assert_eq!(premultiply(Px::rgba(5, 16, 32, 82)), [2, 5, 10, 82]);
    assert_eq!(premultiply(Px::rgba(0x23, 0x28, 0x30, 204)), [28, 32, 38, 204]);
    assert_eq!(premultiply(Px::rgba(9, 9, 9, 255)), [9, 9, 9, 255]);
    assert_eq!(premultiply(Px::rgba(200, 100, 50, 0)), [0, 0, 0, 0]);
    for c in 0..=255u8 {
        for a in 0..=255u8 {
            let [p, ..] = premultiply(Px::rgba(c, 0, 0, a));
            assert!(p <= a, "colour {p} exceeds alpha {a}");
            assert_eq!(u32::from(p), (u32::from(c) * u32::from(a) * 2 + 255) / 510, "MUL({c}, {a})");
        }
    }
}

/// Every alpha against a grid of colours: premultiplied SoverD equals rio's
/// straight `Px::over` within 1 LSB; the straight bytes it replaces do not.
#[test]
fn premultiplied_soverd_matches_straight_over_for_every_alpha() {
    let levels = [0u8, 5, 16, 32, 35, 40, 48, 101, 128, 200, 238, 254, 255];
    let (mut dst, mut src) = (Vec::new(), Vec::new());
    for &c in &levels {
        for &d in &levels {
            for a in 0..=255u8 {
                dst.push(Px::rgba(d, 255 - d, d / 3, 255));
                src.push(Px::rgba(c, c / 2, 255 - c, a));
            }
        }
    }
    let want: Vec<Px> = dst.iter().zip(&src).map(|(&d, &s)| d.over(s)).collect();
    let got = oracle_over(&dst, &src, 256, true);
    let worst = (0..want.len()).map(|i| delta(want[i], got[i])).max().unwrap();
    assert!(worst <= 1, "premultiplied layer is {worst} LSB off");
    assert!(got.iter().all(|p| p.a == 255));

    let unfixed = oracle_over(&dst, &src, 256, false);
    let wrong = (0..want.len()).filter(|&i| delta(want[i], unfixed[i]) > 1).count();
    assert!(wrong > want.len() / 4, "straight bytes only miss {wrong} pixels");
    let red = oracle_over(&[Px::WHITE], &[Px::rgba(0xFF, 0, 0, 0x80)], 1, false);
    assert_eq!(red[0].r, 0x7E, "straight (FF,0,0,80) over white wraps under Plan 9 SoverD");
}

struct Scene {
    desk: WindowedDesktop,
    gui: rio::window::WinId,
    client: Image,
}

/// The example-dark evidence theme: a GUI client at the bottom, an unfocused
/// shell (#232830F0 body at 85 %) and a focused shell above it, both with the
/// #051020 drop shadow, plus a translucent pointer over the unfocused body.
fn example_scene() -> Scene {
    let mut resolved = resolve(&decode(EXAMPLE).unwrap().settings);
    resolved.wallpaper = None;
    let prepared = prepare_style(&resolved, &StdFontSource);
    let (mut desk, first) = WindowedDesktop::with_style(SCREEN, prepared.style);
    desk.wm.hide_window(first);
    desk.style.theme.palette.0[ColorRole::PointerFill as usize] =
        Rgba { r: 0xFF, g: 0xCA, b: 0x68, a: 0xA0 };
    let gui = desk.alloc_term_window(Some(Rectangle::from_coords(30, 30, 330, 250)));
    desk.terms.get_mut(&gui).unwrap().gui_active = true;
    let unfocused = desk.alloc_term_window(Some(Rectangle::from_coords(120, 90, 400, 290)));
    desk.apply_shell_output(unfocused, "term% ls\nlib\nbin\n");
    let focused = desk.alloc_term_window(Some(Rectangle::from_coords(250, 20, 460, 160)));
    desk.apply_shell_output(focused, "term% date\n");
    assert_eq!(desk.wm.focused(), Some(focused));
    assert_eq!(desk.style.opacity(false), 85);
    let publish = desk.geometry(gui).unwrap().publish().unwrap();
    let (w, h) = (publish.dx() as u32, publish.dy() as u32);
    let mut client = Image::new(w, h);
    for y in 0..h {
        for x in 0..w {
            client.set(x, y, Px::rgba((x * 255 / w) as u8, (y * 255 / h) as u8, 0xE0, 255));
        }
    }
    Scene { desk, gui, client }
}

#[test]
fn example_frame_on_memdraw_matches_the_software_composite() {
    let Scene { desk, gui, client } = example_scene();
    let publish = desk.geometry(gui).unwrap().publish().unwrap();
    let theme = desk.style.theme.clone();
    let at = Point::new(200, 200);

    let mut soft = SoftSurface::new(SCREEN);
    soft.set_gui(gui, publish, client.clone());
    let mut renderer = SceneRenderer::new(FsAssets, prepare_style(&desk.style.resolved, &StdFontSource).font, &theme);
    FullScenePresenter::new(GuiMode::Composite).present(&mut soft, &mut renderer, &desk, at).unwrap();

    let (mut display, wire, mut server) = oracle_display(SCREEN);
    let mut device = DeviceSurface::new(&mut display, SCREEN).unwrap();
    let mut img = display.alloc_image(publish, RGBA32, false, Color::WHITE).unwrap();
    img.load_rgba(publish, &client.wire_rgba()).unwrap();
    let mut renderer = SceneRenderer::new(FsAssets, prepare_style(&desk.style.resolved, &StdFontSource).font, &theme);
    let mut target = DrawTarget::new(&mut device, &mut display, BTreeMap::from([(gui, &img)]));
    FullScenePresenter::new(GuiMode::Composite).present(&mut target, &mut renderer, &desk, at).unwrap();
    replay(&wire, &mut server);

    let got = read_back(&server, SCREEN_ID);
    let want = &soft.screen.pixels;
    let w = SCREEN.dx() as usize;
    let inside = |i: usize| publish.contains(Point::new((i % w) as i32, (i / w) as i32));
    // [outside, inside the 85% GUI body] × [1 LSB, 2 LSB]
    let mut hist = [[0usize; 2]; 2];
    for i in 0..want.len() {
        let d = delta(want[i], got[i]);
        // One SoverD rounds (MUL2) where the reference truncates: ≤1 LSB.  Only a
        // translucent layer over the GUI body stacks two such steps.
        let limit = if inside(i) { 2 } else { 1 };
        assert!(d <= limit, "({}, {}) is {d} LSB off: {:?} vs {:?}", i % w, i / w, got[i], want[i]);
        if d > 0 {
            hist[usize::from(inside(i))][usize::from(d) - 1] += 1;
        }
    }
    eprintln!("pixels off by 1/2 LSB: outside GUI body {:?}, inside {:?} (of {})", hist[0], hist[1], want.len());

    assert!(soft.retained.pixels.iter().all(|p| p.a == 255), "the software frame is opaque");
    // The unfocused body really is translucent over the client: the gradient shows through.
    let (a, b) = (got[200 * w + 140], got[200 * w + 300]);
    assert_ne!((a.r, a.g), (b.r, b.g), "client gradient visible through the 85% body");
}
