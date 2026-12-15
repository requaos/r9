//! Wheel pulses through the real `r9-gpui` adapter scroll acme exactly once.

use acme::AcmeFs;
use acme::gpui_view::AcmeGpuiView;
use r9_draw::input::{MouseEvent, SCROLL_DOWN, SCROLL_UP};
use r9_draw::{Point, Rectangle};
use r9_gpui::{EventLoop, PlatformEvent, ScrollLines};

fn tall() -> (AcmeFs, u32, u32) {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 900, 600));
    let text = (0..300).map(|line| format!("line {line}\n")).collect::<String>();
    let a = fs.alloc_window("", &text, None);
    let b = fs.alloc_window("", &text, None);
    assert!(fs.layout.scroll_to(a, 40));
    (fs, a, b)
}

fn body_point(fs: &AcmeFs, id: u32) -> Point {
    fs.layout.pane(id).unwrap().body_rect.min.add(Point::new(20, 8))
}

// Feed a pulse + restore pair and route every resulting platform event.
fn detent(fs: &mut AcmeFs, el: &mut EventLoop, at: Point, bit: i32) -> usize {
    let view = AcmeGpuiView::new(fs.layout.screen());
    let mut routed = 0;
    for buttons in [bit, 0] {
        for event in el.push_mouse(MouseEvent { xy: at, buttons, msec: 1, resized: false }) {
            if let PlatformEvent::ScrollWheel(wheel) = event
                && view.route_scroll(fs, &wheel).is_some()
            {
                routed += 1;
            }
        }
    }
    routed
}

#[test]
fn configured_lines_scroll_once_per_pulse_and_restore() {
    let (mut fs, a, _) = tall();
    let mut el = EventLoop::new();
    el.set_scroll_lines(ScrollLines::Lines(4));
    let at = body_point(&fs, a);
    assert_eq!(detent(&mut fs, &mut el, at, SCROLL_DOWN), 1);
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, 44);
    assert_eq!(detent(&mut fs, &mut el, at, SCROLL_UP), 1);
    assert_eq!(detent(&mut fs, &mut el, at, SCROLL_UP), 1);
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, 36);
}

#[test]
fn standalone_default_is_three_lines() {
    let (mut fs, a, _) = tall();
    let mut el = EventLoop::new();
    let at = body_point(&fs, a);
    detent(&mut fs, &mut el, at, SCROLL_DOWN);
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, 43);
}

#[test]
fn page_uses_the_pane_viewport_rows() {
    let (mut fs, a, _) = tall();
    let rows = fs.layout.visible_lines(a);
    assert!(rows > 2);
    let mut el = EventLoop::new();
    el.set_scroll_lines(ScrollLines::Page);
    el.set_viewport_rows(rows as u64);
    let at = body_point(&fs, a);
    detent(&mut fs, &mut el, at, SCROLL_DOWN);
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, 40 + rows - 1);
}

#[test]
fn wheel_scrolls_the_hovered_pane_without_focusing_it() {
    let (mut fs, a, b) = tall();
    fs.layout.focus(a);
    let mut el = EventLoop::new();
    el.set_scroll_lines(ScrollLines::Lines(2));
    let at = body_point(&fs, b);
    detent(&mut fs, &mut el, at, SCROLL_DOWN);
    assert_eq!(fs.layout.pane(b).unwrap().scroll_line, 2);
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, 40);
    assert_eq!(fs.layout.focused(), Some(a));
}

#[test]
fn huge_steps_clamp_to_the_document() {
    let (mut fs, a, _) = tall();
    let mut el = EventLoop::new();
    el.set_scroll_lines(ScrollLines::Lines(i64::MAX as u64));
    let at = body_point(&fs, a);
    detent(&mut fs, &mut el, at, SCROLL_UP);
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, 0);
    detent(&mut fs, &mut el, at, SCROLL_DOWN);
    let last = fs.layout.pane(a).unwrap().frame.line_count() - 1;
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, last);
}

#[test]
fn wheel_outside_every_pane_is_ignored() {
    let (mut fs, a, _) = tall();
    let mut el = EventLoop::new();
    assert_eq!(detent(&mut fs, &mut el, Point::new(-50, -50), SCROLL_DOWN), 0);
    assert_eq!(fs.layout.pane(a).unwrap().scroll_line, 40);
}
