mod support;

use std::io::Cursor;

use r9_draw::input::{
    BUTTON_1, BUTTON_2, BUTTON_3, Keyboardctl, MouseEvent, Mousectl, SCROLL_DOWN, SCROLL_UP,
};
use r9_gpui::keymap::Modifiers;
use r9_gpui::{Chord, ChordTracker, EventLoop, PlatformEvent, ScrollDelta};

fn packet(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: r9_draw::Point::new(x, y), buttons, msec, resized: false }
}

fn chord_sequence() -> Vec<u8> {
    let packets = [
        packet(10, 10, 0, 100),
        packet(10, 10, BUTTON_1, 110),
        packet(10, 10, BUTTON_1 | BUTTON_2, 120),
        packet(10, 10, BUTTON_1, 130),
        packet(10, 10, 0, 140),
        packet(10, 10, BUTTON_1, 150),
        packet(10, 10, BUTTON_1 | BUTTON_3, 160),
        packet(10, 10, BUTTON_3, 170),
        packet(10, 10, 0, 180),
        packet(10, 10, BUTTON_2, 190),
        packet(10, 10, 0, 200),
        packet(10, 10, BUTTON_3, 210),
        packet(10, 10, 0, 220),
        packet(10, 10, SCROLL_UP, 230),
        packet(10, 10, 0, 240),
        packet(10, 10, SCROLL_DOWN, 250),
    ];
    let mut bytes = Vec::new();
    for event in packets {
        bytes.extend_from_slice(&event.encode_49b());
    }
    bytes
}

#[test]
fn mousectl_packets_translate_three_button_chords_and_scroll() {
    let mut mouse = Mousectl::with_transport(Cursor::new(chord_sequence()));
    let mut event_loop = EventLoop::new();
    let mut events = Vec::new();
    while let Ok(packet) = mouse.read() {
        events.extend(event_loop.push_mouse(packet));
    }

    let chords: Vec<Chord> = events
        .iter()
        .filter_map(|event| match event {
            PlatformEvent::Chord(chord) => Some(chord.chord),
            _ => None,
        })
        .collect();
    assert_eq!(chords, vec![Chord::Snarf, Chord::Paste, Chord::Exec, Chord::Plumb]);

    let downs = events.iter().filter(|event| matches!(event, PlatformEvent::MouseDown(_))).count();
    let ups = events.iter().filter(|event| matches!(event, PlatformEvent::MouseUp(_))).count();
    assert_eq!(downs, 6);
    assert_eq!(ups, 6);

    let scrolls: Vec<f32> = events
        .iter()
        .filter_map(|event| match event {
            PlatformEvent::ScrollWheel(wheel) => match wheel.delta {
                ScrollDelta::Lines { y, .. } => Some(y),
                ScrollDelta::Pixels { .. } => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(scrolls, vec![3.0, -3.0]);
}

#[test]
fn chord_tracker_does_not_repeat_a_held_chord_or_promote_a_release() {
    let mut tracker = ChordTracker::new();
    assert_eq!(tracker.update(BUTTON_1, 1).chord, None);
    assert_eq!(tracker.update(BUTTON_1 | BUTTON_2, 2).chord, Some(Chord::Snarf));
    assert_eq!(tracker.update(BUTTON_1 | BUTTON_2, 3).chord, None);
    assert_eq!(tracker.update(BUTTON_2, 4).chord, None, "release must not become Exec");
    assert_eq!(tracker.update(0, 5).chord, None);
    assert_eq!(tracker.update(BUTTON_2, 6).chord, Some(Chord::Exec));
}

#[test]
fn utf8_cons_runes_become_gpui_keys_and_text() {
    let mut keyboard =
        Keyboardctl::with_transport(Cursor::new("q→\u{1F600}\x01A\u{F00E}\n".as_bytes().to_vec()));
    let mut event_loop = EventLoop::new();
    let mut keys = Vec::new();
    while let Ok(event) = keyboard.read_key() {
        keys.push(event_loop.push_key(event));
    }

    let downs: Vec<_> = keys
        .into_iter()
        .filter_map(|event| match event {
            PlatformEvent::KeyDown(down) => Some(down),
            _ => None,
        })
        .collect();
    let names: Vec<&str> = downs.iter().map(|down| down.keystroke.key.as_str()).collect();
    assert_eq!(names, vec!["q", "→", "😀", "a", "a", "up", "enter"]);

    assert_eq!(downs[0].text.as_deref(), Some("q"));
    assert_eq!(downs[1].text.as_deref(), Some("→"));
    assert_eq!(downs[2].text.as_deref(), Some("😀"));
    assert_eq!(downs[3].text, None, "Ctrl+A is a binding, not committed text");
    assert!(downs[3].keystroke.modifiers.control);
    assert!(downs[4].keystroke.modifiers.shift);
    assert_eq!(downs[4].text.as_deref(), Some("A"));
    assert_eq!(downs[5].keystroke.key, "up");
    assert_eq!(downs[6].text.as_deref(), Some("\n"));
    assert_eq!(event_loop.modifiers(), Modifiers::default());
}

#[test]
fn click_count_tracks_double_click_distance_and_time() {
    let mut event_loop = EventLoop::new();
    let mut bytes = Vec::new();
    for (msec, buttons) in [(900, 0), (1000, BUTTON_1), (1050, 0), (1200, BUTTON_1), (1250, 0)] {
        bytes.extend_from_slice(&packet(5, 5, buttons, msec).encode_49b());
    }
    bytes.extend_from_slice(&packet(40, 40, 0, 1290).encode_49b());
    bytes.extend_from_slice(&packet(40, 40, BUTTON_1, 1300).encode_49b());
    bytes.extend_from_slice(&packet(40, 40, 0, 1310).encode_49b());

    let mut mouse = Mousectl::with_transport(Cursor::new(bytes));
    let mut counts = Vec::new();
    while let Ok(event) = mouse.read() {
        for translated in event_loop.push_mouse(event) {
            if let PlatformEvent::MouseDown(down) = translated {
                counts.push(down.click_count);
            }
        }
    }
    assert_eq!(counts, vec![1, 2, 1]);
}
