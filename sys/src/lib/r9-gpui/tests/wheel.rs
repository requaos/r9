//! Wheel lines policy, same-packet button edges and non-sticky pointer modifiers.

mod support;

use std::rc::Rc;

use r9_draw::input::{BUTTON_1, MouseEvent, SCROLL_DOWN, SCROLL_UP};
use r9_gpui::keymap::Modifiers;
use r9_gpui::{
    EventLoop, PlatformEvent, R9Platform, R9Window, ScrollDelta, ScrollLines, Size, WindowOptions,
    px,
};
use support::{MockDraw, MockWsys, display_with_draw, test_display};

fn packet(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: r9_draw::Point::new(x, y), buttons, msec, resized: false }
}

fn wheel_lines(events: &[PlatformEvent]) -> Vec<f32> {
    events
        .iter()
        .filter_map(|e| match e {
            PlatformEvent::ScrollWheel(w) => match w.delta {
                ScrollDelta::Lines { y, .. } => Some(y),
                ScrollDelta::Pixels { .. } => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn standalone_default_is_three_lines_per_detent() {
    let mut el = EventLoop::new();
    assert_eq!(el.scroll_lines(), ScrollLines::Lines(3));
    let mut events = el.push_mouse(packet(1, 1, SCROLL_UP, 1));
    events.extend(el.push_mouse(packet(1, 1, 0, 2)));
    events.extend(el.push_mouse(packet(1, 1, SCROLL_DOWN, 3)));
    assert_eq!(wheel_lines(&events), vec![3.0, -3.0]);
}

#[test]
fn configured_lines_apply_once_per_pulse() {
    let mut el = EventLoop::new();
    el.set_scroll_lines(ScrollLines::Lines(5));
    let mut events = el.push_mouse(packet(1, 1, SCROLL_DOWN, 1));
    events.extend(el.push_mouse(packet(1, 1, 0, 2)));
    assert_eq!(wheel_lines(&events), vec![-5.0], "the restore record never scrolls");
}

#[test]
fn page_uses_client_viewport_rows_minus_one() {
    let mut el = EventLoop::new();
    el.set_scroll_lines(ScrollLines::Page);
    el.set_viewport_rows(40);
    assert_eq!(wheel_lines(&el.push_mouse(packet(1, 1, SCROLL_UP, 1))), vec![39.0]);
    el.set_viewport_rows(0);
    assert_eq!(wheel_lines(&el.push_mouse(packet(1, 1, SCROLL_UP, 2))), vec![1.0]);
}

#[test]
fn real_pointer_modifiers_are_reported_until_replaced() {
    let mut el = EventLoop::new();
    let ctrl = Modifiers { control: true, ..Modifiers::default() };
    el.set_pointer_modifiers(ctrl);
    let events = el.push_mouse(packet(2, 2, BUTTON_1, 1));
    assert!(events.iter().any(|e| matches!(e, PlatformEvent::MouseDown(d) if d.modifiers == ctrl)));
    el.set_pointer_modifiers(Modifiers::default());
    let events = el.push_mouse(packet(2, 2, 0, 2));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, PlatformEvent::MouseUp(u) if u.modifiers == Modifiers::default()))
    );
}

fn window(height: u32) -> Rc<R9Window> {
    let surface: Rc<dyn r9_gpui::SoftwareSurface> =
        Rc::new(display_with_draw(MockDraw::new(), 800, 600));
    let platform = R9Platform::with_parts(
        "wheel",
        Rc::new(MockWsys::new()),
        surface,
        None,
        test_display(800, 600, 1.0),
    );
    platform.open_window(WindowOptions::new("wheel", 320, height)).expect("window")
}

fn scroll_file(name: &str, value: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("r9-gpui-{}-{name}", std::process::id()));
    std::fs::write(&path, value).expect("scroll file");
    path
}

fn detent(window: &R9Window) -> Vec<f32> {
    let mut events = window.handle_mouse(packet(10, 10, SCROLL_DOWN, 1));
    events.extend(window.handle_mouse(packet(10, 10, 0, 2)));
    wheel_lines(&events)
}

#[test]
fn window_page_derives_rows_from_bounds_and_line_height() {
    let window = window(200);
    let path = scroll_file("page", "page\n");
    window.set_scroll_file(&path);
    assert_eq!(detent(&window), vec![-1.0], "no line height yet: one line");
    window.set_line_height(px(20.0));
    assert_eq!(detent(&window), vec![-9.0]);
    window.resize(Size::new(px(320.0), px(400.0))).expect("resize");
    assert_eq!(detent(&window), vec![-19.0]);
    let _ = std::fs::remove_file(path);
}

#[test]
fn window_without_rio_keeps_the_three_line_fallback() {
    let window = window(200);
    window.set_scroll_file(std::env::temp_dir().join("r9-gpui-absent-scroll-file"));
    window.set_line_height(px(20.0));
    assert_eq!(detent(&window), vec![-3.0]);
}
