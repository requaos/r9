#[allow(dead_code)]
mod full_scene_oracle;
mod mali_support;
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use full_scene_oracle::draw_server::DrawServer;
use r9_draw::{Color, Display, RGBA32, Rectangle};
use r9_gpui::software::SharedDisplay;
use r9_gpui::{
    AtlasKind, AtlasRect, AtlasTile, MonochromeSprite, PlatformEvent, R9Platform, Scene,
    ScenePresenter, ScenePrimitive, SoftwareScenePresenter, SoftwareSurface, WindowOptions,
};
use support::{MockDraw, MockWsys, display_with_draw, test_display};

#[derive(Default)]
struct Fills(RefCell<Vec<(Rectangle, Color)>>);

impl SoftwareSurface for Fills {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
        self.0.borrow_mut().push((rect, color));
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
}

fn tile(width: u32, height: u32) -> AtlasTile {
    AtlasTile { kind: AtlasKind::Monochrome, rect: AtlasRect::new(1, 1, width, height), image: 1 }
}

#[test]
fn software_presenter_draws_glyph_mask_runs_instead_of_a_solid_block() {
    let fills = Rc::new(Fills::default());
    let mut presenter = SoftwareScenePresenter::new(fills.clone(), 64, 64);
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 64, 64));
    let mask = vec![255, 0, 255, 0, 255, 0];
    scene.push(ScenePrimitive::MonochromeSprite(
        MonochromeSprite::new(Rectangle::from_coords(10, 20, 13, 22), tile(3, 2), Color::WHITE)
            .with_mask(mask),
    ));
    presenter.render(&scene).expect("render");
    assert_eq!(
        fills.0.borrow().clone(),
        vec![
            (Rectangle::from_coords(0, 0, 64, 64), Color::BLACK),
            (Rectangle::from_coords(10, 20, 11, 21), Color::WHITE),
            (Rectangle::from_coords(12, 20, 13, 21), Color::WHITE),
            (Rectangle::from_coords(11, 21, 12, 22), Color::WHITE),
        ]
    );
}

#[test]
fn software_presenter_clips_glyph_mask_runs_to_the_sprite_clip() {
    let fills = Rc::new(Fills::default());
    let mut presenter = SoftwareScenePresenter::new(fills.clone(), 64, 64);
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 64, 64));
    let mut sprite =
        MonochromeSprite::new(Rectangle::from_coords(10, 20, 13, 22), tile(3, 2), Color::WHITE)
            .with_mask(vec![255, 0, 255, 0, 255, 0]);
    sprite.clip = Rectangle::from_coords(11, 20, 13, 22);
    scene.push(ScenePrimitive::MonochromeSprite(sprite));
    presenter.render(&scene).expect("render");
    assert_eq!(
        fills.0.borrow().clone(),
        vec![
            (Rectangle::from_coords(0, 0, 64, 64), Color::BLACK),
            (Rectangle::from_coords(12, 20, 13, 21), Color::WHITE),
            (Rectangle::from_coords(11, 21, 12, 22), Color::WHITE),
        ]
    );
}

#[test]
fn software_surface_translates_scene_rects_to_the_window_screen_origin() {
    let draw = MockDraw::new();
    let display = Display::new(draw.clone(), Rectangle::from_coords(10, 20, 90, 80), RGBA32);
    // First fill allocates the colour tile and opaque mask; the next is one draw packet.
    display.fill_rect(Rectangle::from_coords(0, 0, 1, 1), Color::WHITE).expect("warm");
    display.flush().expect("flush warm");
    let before = draw.bytes().len();
    display.fill_rect(Rectangle::from_coords(0, 0, 5, 5), Color::WHITE).expect("fill");
    display.flush().expect("flush fill");
    let bytes = draw.bytes();
    let packet = &bytes[before..];
    assert!(packet.len() >= 45, "one draw packet, got {}", packet.len());
    let at = |offset: usize| i32::from_le_bytes(packet[offset..offset + 4].try_into().unwrap());
    assert_eq!((at(13), at(17), at(21), at(25)), (10, 20, 15, 25));
}

struct Resizable {
    rect: Rc<RefCell<Rectangle>>,
    fills: RefCell<Vec<(Rectangle, Color)>>,
}

impl SoftwareSurface for Resizable {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
        self.fills.borrow_mut().push((rect, color));
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }

    fn reattach(&self) -> std::io::Result<Option<Rectangle>> {
        Ok(Some(*self.rect.borrow()))
    }
}

#[test]
fn reattach_refits_the_window_to_rios_republished_rect() {
    let rect = Rc::new(RefCell::new(Rectangle::from_coords(100, 80, 900, 680)));
    let surface: Rc<dyn SoftwareSurface> =
        Rc::new(Resizable { rect: Rc::clone(&rect), fills: RefCell::new(Vec::new()) });
    let platform = R9Platform::with_parts(
        "test",
        Rc::new(MockWsys::new()),
        Rc::clone(&surface),
        None,
        test_display(800, 600, 1.0),
    );
    let window = platform.open_window(WindowOptions::new("inst", 800, 600)).expect("window");
    let resize = r9_draw::input::MouseEvent {
        xy: r9_draw::Point::new(100, 80),
        buttons: 0,
        msec: 1,
        resized: true,
    };
    assert!(window.handle_mouse(resize).is_empty(), "a resize record is not a pointer sample");
    assert_eq!(window.reattach().expect("reattach"), Some((800, 600)));
    assert_eq!(window.bounds().size, r9_gpui::Size::new(r9_gpui::px(800.0), r9_gpui::px(600.0)));
    assert_eq!(window.bounds().origin, r9_gpui::Point::new(r9_gpui::px(100.0), r9_gpui::px(80.0)));
    *rect.borrow_mut() = Rectangle::from_coords(20, 30, 520, 430);
    assert_eq!(window.reattach().expect("reattach"), Some((500, 400)));
    assert_eq!(window.bounds().size, r9_gpui::Size::new(r9_gpui::px(500.0), r9_gpui::px(400.0)));
    assert_eq!(window.bounds().origin, r9_gpui::Point::new(r9_gpui::px(20.0), r9_gpui::px(30.0)));
}

#[test]
fn open_window_keeps_the_screen_origin_for_absolute_mouse_records() {
    let surface: Rc<dyn SoftwareSurface> = Rc::new(Fills::default());
    let primary = r9_gpui::R9Display::with_scale(0, Rectangle::from_coords(100, 80, 900, 680), 1.0);
    let platform = R9Platform::with_parts("test", Rc::new(MockWsys::new()), surface, None, primary);
    let window = platform.open_window(WindowOptions::new("inst", 300, 200)).expect("window");
    assert_eq!(window.bounds().origin, r9_gpui::Point::new(r9_gpui::px(100.0), r9_gpui::px(80.0)));
    assert_eq!(window.bounds().size, r9_gpui::Size::new(r9_gpui::px(300.0), r9_gpui::px(200.0)));
    let click = r9_draw::input::MouseEvent {
        xy: r9_draw::Point::new(140, 110),
        buttons: 1,
        msec: 2,
        resized: false,
    };
    let events = window.handle_mouse(click);
    assert!(
        events.iter().any(|event| matches!(
            event,
            PlatformEvent::MouseDown(down)
                if down.position == r9_gpui::Point::new(r9_gpui::px(40.0), r9_gpui::px(30.0))
        )),
        "click at screen (140,110) is window-local (40,30): {events:?}"
    );
}

#[test]
fn shared_display_uploads_complete_frame_on_every_flush() {
    let draw = MockDraw::new();
    let display = display_with_draw(draw.clone(), 128, 64);
    let surface = SharedDisplay::new(display);
    let mut server = DrawServer::new(128, 64);
    let mut offset = 0usize;
    let full = Rectangle::from_coords(0, 0, 128, 64);

    surface.fill_rect(full, Color::BLACK).expect("fill");
    surface.flush().expect("first flush");
    let bytes = draw.bytes();
    let first = server.apply(&bytes[offset..]);
    offset = bytes.len();
    assert!(first.complete, "first flush uploaded only {}/{} pixels", first.touched, first.total);
    assert_eq!(first.flushes, 1);

    // The same frame again still uploads the complete frame: no dirty-tile skip.
    surface.fill_rect(full, Color::BLACK).expect("fill");
    surface.flush().expect("idle flush");
    let bytes = draw.bytes();
    let idle = server.apply(&bytes[offset..]);
    offset = bytes.len();
    assert!(idle.complete, "idle flush uploaded only {}/{} pixels", idle.touched, idle.total);
    assert_eq!(idle.flushes, 1);

    // A small change also uploads the complete frame, with correct displayed pixels.
    surface.fill_rect(Rectangle::from_coords(10, 10, 22, 22), Color::RED).expect("patch");
    surface.flush().expect("patch flush");
    let bytes = draw.bytes();
    let patched = server.apply(&bytes[offset..]);
    assert!(
        patched.complete,
        "patch flush uploaded only {}/{} pixels",
        patched.touched, patched.total
    );
    assert_eq!(patched.flushes, 1);
    assert_eq!(server.screen.pixel(10, 10), [255, 0, 0, 255]);
    assert_eq!(server.screen.pixel(0, 0), [0, 0, 0, 255]);
    assert_eq!(server.screen.pixel(127, 63), [0, 0, 0, 255]);
}
