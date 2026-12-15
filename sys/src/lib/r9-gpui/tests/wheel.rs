//! Wheel lines policy, same-packet button edges and non-sticky pointer modifiers.

use r9_draw::input::{BUTTON_1, MouseEvent, SCROLL_DOWN, SCROLL_UP};
use r9_gpui::keymap::Modifiers;
use r9_gpui::{EventLoop, PlatformEvent, ScrollDelta, ScrollLines};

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
