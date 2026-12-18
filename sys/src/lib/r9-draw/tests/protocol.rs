//! Public-API integration coverage for geometry, colors, input and frames.

use std::io;

use r9_draw::color::{ARGB32, CMAP8, Channel, Color, GREY8, RGB24, RGBA32, XRGB32};
use r9_draw::frame::Frame;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{
    BUTTON_1, BUTTON_2, BUTTON_3, Keyboardctl, MouseEvent, Mousectl, SCROLL_DOWN, SCROLL_UP,
    encode_mouse_packet, parse_mouse_packet,
};

#[test]
fn geometry_canonicalizes_clips_and_checks_overflow() {
    let r = Rectangle::from_coords(2, 8, 10, 4).canonical();
    assert_eq!(r, Rectangle::from_coords(2, 4, 10, 8));
    assert!(r.contains(Point::new(9, 7)));
    assert!(!r.contains(Point::new(10, 7)));
    assert_eq!(r.dx(), 8);
    assert_eq!(r.dy(), 4);
    assert_eq!(
        r.intersect(Rectangle::from_coords(8, 0, 20, 20)),
        Some(Rectangle::from_coords(8, 4, 10, 8))
    );
    assert_eq!(r.inset(1), Rectangle::from_coords(3, 5, 9, 7));
    assert_eq!(r.checked_inset(i32::MAX), None);
    assert_eq!(Point::new(i32::MAX, 0).checked_add(Point::new(1, 0)), None);
}

#[test]
fn channel_descriptors_match_the_server_mapping() {
    assert_eq!(RGBA32, Channel(0x0818_2848));
    assert_eq!(RGB24, Channel(0x0008_1828));
    assert_eq!(XRGB32, Channel(0x6808_1828));
    assert_eq!(GREY8, Channel(0x38));
    assert_eq!(CMAP8, Channel(0x58));
    assert_eq!(RGBA32.ctl_name(), "r8g8b8a8");
    assert_eq!(RGB24.ctl_name(), "r8g8b8");
    assert_eq!(XRGB32.ctl_name(), "x8r8g8b8");
    assert_eq!(GREY8.ctl_name(), "k8");
    assert_eq!(CMAP8.ctl_name(), "m8");
    assert_eq!(Channel::from_ctl_name("r8g8b8a8"), Some(RGBA32));
    assert_eq!(Channel::from_ctl_name("4444"), None);
    assert_eq!((RGBA32.bytes_per_pixel(), RGB24.bytes_per_pixel()), (4, 3));
    let red = Color::rgba(0xFF, 0, 0, 0xFF);
    assert_eq!(red, Color::RED);
    let one = r9_draw::Rectangle::from_coords(0, 0, 1, 1);
    assert_eq!(RGBA32.pack_rgba(one, &[0xFF, 0, 0, 0xFF]).unwrap(), [0xFF, 0, 0, 0xFF]);
    assert_eq!(ARGB32.pack_rgba(one, &[0xFF, 0, 0, 0xFF]).unwrap(), [0, 0, 0xFF, 0xFF]);
    assert_eq!(RGBA32.decode(RGBA32.encode(red)), red);
}

#[test]
fn mouse_packets_are_49_ascii_bytes_for_m_and_r() {
    for (opcode, resized) in [(b'm', false), (b'r', true)] {
        let event = MouseEvent {
            xy: Point::new(140, 80),
            buttons: BUTTON_1 | BUTTON_2,
            msec: 1150,
            resized,
        };
        let packet = encode_mouse_packet(&event).expect("encode");
        assert_eq!(packet.len(), 49);
        assert_eq!(packet[0], opcode);
        assert_eq!(std::str::from_utf8(&packet[1..13]).unwrap().trim(), "140");
        assert_eq!(std::str::from_utf8(&packet[13..25]).unwrap().trim(), "80");
        assert_eq!(std::str::from_utf8(&packet[25..37]).unwrap().trim(), "3");
        assert_eq!(std::str::from_utf8(&packet[37..49]).unwrap().trim(), "1150");
        assert_eq!(parse_mouse_packet(&packet).unwrap(), event);
    }
    for scroll in [SCROLL_UP, SCROLL_DOWN] {
        let event = MouseEvent { buttons: scroll, ..MouseEvent::default() };
        assert_eq!(parse_mouse_packet(&encode_mouse_packet(&event).unwrap()).unwrap(), event);
    }
    let mut ctl = Mousectl::with_transport(io::Cursor::new(
        encode_mouse_packet(&MouseEvent { buttons: BUTTON_3, ..MouseEvent::default() })
            .unwrap()
            .to_vec(),
    ));
    let event = ctl.read().expect("read");
    assert!(event.has_button(BUTTON_3));
}

#[test]
fn keyboard_reads_utf8_runes_from_a_stream() {
    let bytes = "aé→😀".as_bytes().to_vec();
    let mut ctl = Keyboardctl::with_transport(io::Cursor::new(bytes));
    assert_eq!(ctl.read_rune().unwrap(), 'a');
    assert_eq!(ctl.read_rune().unwrap(), 'é');
    assert_eq!(ctl.read_rune().unwrap(), '→');
    assert_eq!(ctl.read_rune().unwrap(), '😀');
    assert!(ctl.read_rune().is_err());
}

#[test]
fn frame_wraps_selects_and_maps_points() {
    let mut frame = Frame::new(Rectangle::from_coords(0, 0, 64, 200), 16, 8);
    frame.insert("one two three", 0);
    assert_eq!(frame.line_texts(), vec!["one two ", "three"]);
    frame.select(4, 7);
    assert_eq!(frame.selected_text(), "two");
    assert_eq!(frame.ptofchar(8), Point::new(0, 16));
    assert_eq!(frame.charofpt(Point::new(0, 16)), 8);
    assert_eq!(frame.charofpt(Point::new(999, 999)), frame.nchars);

    frame.insert("X", 4);
    assert_eq!(frame.text(), "one Xtwo three");
    frame.delete(4, 5);
    assert_eq!(frame.text(), "one two three");
    frame.clear();
    assert_eq!(frame.line_texts(), vec![""]);
}
