//! Native desktop integration: classic pixel goldens captured from the
//! pre-integration renderer, plus routing and pointer-pipeline witnesses.

use guitools::pixel::Image;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use rio::desktop::{WindowedDesktop, raster_for, render_desktop};
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 480, 320);

// FNV-1a over RGBA bytes of the pre-integration `render_desktop` output.
const GOLDEN_WINDOWS: u64 = 0x3275_1587_00b0_fd25;
const GOLDEN_MENU: u64 = 0x6343_1912_b9ef_0bf4;
const GOLDEN_SWEEP: u64 = 0x19b0_dfca_18d6_3d15;

fn fnv(img: &Image) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in &img.pixels {
        for b in [p.r, p.g, p.b, p.a] {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn mouse(x: i32, y: i32, buttons: i32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec: 1, resized: false }
}

struct Scene {
    desk: WindowedDesktop,
    w1: WinId,
    w2: WinId,
    w3: WinId,
}

fn classic_scene() -> Scene {
    let (mut desk, w1) = WindowedDesktop::new(SCREEN);
    let history: String = (0..14).map(|n| format!("line {n} of the first shell\n")).collect();
    desk.apply_shell_output(w1, &history);
    desk.apply_shell_output(w1, "a long line that wraps across the narrow console grid twice over\nterm% ");
    desk.terms.get_mut(&w1).unwrap().scrollback = 2;
    let w3 = desk.alloc_term_window(Some(Rectangle::from_coords(10, 200, 140, 300)));
    desk.terms.get_mut(&w3).unwrap().gui_active = true;
    let w2 = desk.alloc_term_window(Some(Rectangle::from_coords(200, 120, 460, 300)));
    let out: String = (0..30).map(|n| format!("{n}: ok\n")).collect();
    desk.apply_shell_output(w2, &out);
    desk.apply_shell_output(w2, "term% ");
    for ch in "echo hi".chars() {
        desk.handle_rune(ch);
    }
    Scene { desk, w1, w2, w3 }
}

fn render(desk: &WindowedDesktop) -> Image {
    let mut img = raster_for(SCREEN);
    render_desktop(&mut img, desk);
    img
}

fn menu_scene() -> Scene {
    let mut s = classic_scene();
    s.desk.handle_mouse(mouse(5, 5, 4));
    let r = s.desk.menu.as_ref().unwrap().origin;
    s.desk.handle_mouse(mouse(r.x + 10, r.y + 2 + 22 + 8, 4));
    s
}

fn sweep_scene() -> Scene {
    let mut s = classic_scene();
    s.desk.wm.hide_window(s.w3);
    s.desk.handle_mouse(mouse(5, 5, 4));
    let r = s.desk.menu.as_ref().unwrap().origin;
    s.desk.handle_mouse(mouse(r.x + 10, r.y + 8, 0));
    s.desk.handle_mouse(mouse(20, 20, 4));
    s.desk.handle_mouse(mouse(300, 200, 4));
    s
}

#[test]
fn classic_goldens_match_pre_integration_pixels() {
    let got = [
        fnv(&render(&classic_scene().desk)),
        fnv(&render(&menu_scene().desk)),
        fnv(&render(&sweep_scene().desk)),
    ];
    if std::env::var_os("RIO_PRINT_GOLDENS").is_some() {
        eprintln!("goldens: {got:#018x?}");
    }
    if let Some(dir) = std::env::var_os("RIO_DUMP_GOLDENS") {
        for (name, s) in [("windows", classic_scene()), ("menu", menu_scene()), ("sweep", sweep_scene())] {
            let img = render(&s.desk);
            let mut ppm = format!("P6 {} {} 255\n", img.width, img.height).into_bytes();
            img.pixels.iter().for_each(|p| ppm.extend([p.r, p.g, p.b]));
            std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), ppm).unwrap();
        }
    }
    assert_eq!(got, [GOLDEN_WINDOWS, GOLDEN_MENU, GOLDEN_SWEEP]);
    let s = classic_scene();
    assert_eq!(s.desk.wm.focused(), Some(s.w2));
    let _ = s.w1;
}
