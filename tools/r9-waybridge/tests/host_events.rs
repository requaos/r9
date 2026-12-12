mod support;

use r9_waybridge::rio_bridge::{MousePacket, RioEvent};
use r9_waybridge::wl_wire::{Arg, Interface};
use support::{
    DATA_DEVICE, Harness, KEYBOARD, POINTER, SURFACE, TOPLEVEL, XDG_SURFACE, decode_event,
    frames_with, parse_array_u32, parse_i32, parse_str, parse_u32,
};

fn fixed(arg: &Arg) -> i32 {
    match arg {
        Arg::Fixed(value) => value.raw(),
        other => panic!("expected fixed, got {other:?}"),
    }
}

fn pointer_opcodes(frames: &[Vec<u8>]) -> Vec<u16> {
    frames.iter().map(|frame| r9_waybridge::wl_wire::parse_frame(frame).unwrap().0.opcode).collect()
}

#[test]
fn host_resize_becomes_toplevel_and_surface_configure() {
    let mut harness = Harness::new();
    harness.map();
    let _ = harness.take();

    harness.inject(RioEvent::Resize { wid: 100, width: 800, height: 600 });
    assert_eq!(harness.pump(), 1);
    let out = harness.take();
    assert_eq!(out.len(), 2, "configure sequence: {out:?}");

    let (object, args) = decode_event(&out[0], Interface::XdgToplevel, 0);
    assert_eq!(object, TOPLEVEL);
    assert_eq!(parse_i32(&args[0]), 800);
    assert_eq!(parse_i32(&args[1]), 600);
    assert_eq!(parse_array_u32(&args[2]), vec![4], "activated window state");

    let (object, args) = decode_event(&out[1], Interface::XdgSurface, 0);
    assert_eq!(object, XDG_SURFACE);
    assert!(parse_u32(&args[0]) > 0);
}

#[test]
fn mouse_click_chord_scroll_and_release_emit_exact_pointer_frames() {
    let mut harness = Harness::new();
    harness.map();
    let _ = harness.take();

    harness.inject(RioEvent::Mouse {
        wid: 100,
        packet: MousePacket { x: 10, y: 20, buttons: 1, msec: 1000, resized: false },
    });
    harness.pump();
    let out = harness.take();
    assert_eq!(pointer_opcodes(&out), vec![0, 2, 3, 5]);
    let (object, args) = decode_event(&out[0], Interface::WlPointer, 0);
    assert_eq!(object, POINTER);
    assert_eq!(parse_u32(&args[1]), SURFACE);
    assert_eq!(fixed(&args[2]), 10 * 256);
    assert_eq!(fixed(&args[3]), 20 * 256);
    let (_, args) = decode_event(&out[2], Interface::WlPointer, 3);
    assert_eq!(parse_u32(&args[2]), 0x110);
    assert_eq!(parse_u32(&args[3]), 1);

    harness.inject(RioEvent::Mouse {
        wid: 100,
        packet: MousePacket { x: 11, y: 21, buttons: 7, msec: 1010, resized: false },
    });
    harness.pump();
    let out = harness.take();
    assert_eq!(pointer_opcodes(&out), vec![2, 3, 3, 5]);
    let buttons: Vec<(u32, u32)> = frames_with(&out, Interface::WlPointer, 3)
        .iter()
        .map(|frame| {
            let (_, args) = decode_event(frame, Interface::WlPointer, 3);
            (parse_u32(&args[2]), parse_u32(&args[3]))
        })
        .collect();
    assert_eq!(buttons, vec![(0x112, 1), (0x111, 1)]);

    harness.inject(RioEvent::Mouse {
        wid: 100,
        packet: MousePacket { x: 11, y: 21, buttons: 0, msec: 1020, resized: false },
    });
    harness.pump();
    let out = harness.take();
    assert_eq!(pointer_opcodes(&out), vec![2, 3, 3, 3, 5]);
    let buttons: Vec<(u32, u32)> = frames_with(&out, Interface::WlPointer, 3)
        .iter()
        .map(|frame| {
            let (_, args) = decode_event(frame, Interface::WlPointer, 3);
            (parse_u32(&args[2]), parse_u32(&args[3]))
        })
        .collect();
    assert_eq!(buttons, vec![(0x110, 0), (0x112, 0), (0x111, 0)]);

    harness.inject(RioEvent::Mouse {
        wid: 100,
        packet: MousePacket { x: 12, y: 22, buttons: 16, msec: 1030, resized: false },
    });
    harness.pump();
    let out = harness.take();
    assert_eq!(pointer_opcodes(&out), vec![2, 6, 4, 5]);
    let (_, args) = decode_event(&out[2], Interface::WlPointer, 4);
    assert_eq!(parse_u32(&args[1]), 0);
    assert_eq!(fixed(&args[2]), 2560);
}

#[test]
fn keyboard_runes_become_evdev_key_pairs_with_modifiers() {
    let mut harness = Harness::new();
    harness.map();
    let _ = harness.take();

    harness.inject(RioEvent::Key { wid: 100, rune: 'q' });
    harness.pump();
    let out = harness.take();
    let keys: Vec<(u32, u32)> = frames_with(&out, Interface::WlKeyboard, 3)
        .iter()
        .map(|frame| {
            let (_, args) = decode_event(frame, Interface::WlKeyboard, 3);
            (parse_u32(&args[2]), parse_u32(&args[3]))
        })
        .collect();
    assert_eq!(keys, vec![(16, 1), (16, 0)]);
    let modifiers = frames_with(&out, Interface::WlKeyboard, 4);
    let (_, args) = decode_event(&modifiers[0], Interface::WlKeyboard, 4);
    assert_eq!(parse_u32(&args[1]), 0);

    harness.inject(RioEvent::Key { wid: 100, rune: 'A' });
    harness.pump();
    let out = harness.take();
    let keys: Vec<(u32, u32)> = frames_with(&out, Interface::WlKeyboard, 3)
        .iter()
        .map(|frame| {
            let (_, args) = decode_event(frame, Interface::WlKeyboard, 3);
            (parse_u32(&args[2]), parse_u32(&args[3]))
        })
        .collect();
    assert_eq!(keys, vec![(42, 1), (30, 1), (30, 0), (42, 0)]);
    let (_, args) =
        decode_event(&frames_with(&out, Interface::WlKeyboard, 4)[0], Interface::WlKeyboard, 4);
    assert_eq!(parse_u32(&args[1]), 1, "shift depressed mask");

    harness.inject(RioEvent::Key { wid: 100, rune: '\x03' });
    harness.pump();
    let out = harness.take();
    let keys: Vec<(u32, u32)> = frames_with(&out, Interface::WlKeyboard, 3)
        .iter()
        .map(|frame| {
            let (_, args) = decode_event(frame, Interface::WlKeyboard, 3);
            (parse_u32(&args[2]), parse_u32(&args[3]))
        })
        .collect();
    assert_eq!(keys, vec![(29, 1), (46, 1), (46, 0), (29, 0)]);
    let (_, args) =
        decode_event(&frames_with(&out, Interface::WlKeyboard, 4)[0], Interface::WlKeyboard, 4);
    assert_eq!(parse_u32(&args[1]), 4, "ctrl depressed mask");
}

#[test]
fn host_close_becomes_xdg_toplevel_close_once() {
    let mut harness = Harness::new();
    harness.map();
    let _ = harness.take();

    harness.inject(RioEvent::Close { wid: 100 });
    harness.pump();
    let out = harness.take();
    assert_eq!(out.len(), 1);
    let (object, args) = decode_event(&out[0], Interface::XdgToplevel, 1);
    assert_eq!(object, TOPLEVEL);
    assert!(args.is_empty());

    harness.inject(RioEvent::Close { wid: 100 });
    harness.pump();
    assert!(harness.take().is_empty());

    harness.bridge.host_mut().clear_logs();
    harness.destroy_toplevel();
    assert_eq!(harness.wctl(), vec![String::from("delete")]);
}

#[test]
fn focus_round_trip_toggles_activated_and_keyboard_focus() {
    let mut harness = Harness::new();
    harness.map();
    let _ = harness.take();

    harness.inject(RioEvent::Focus { wid: 100, focused: false });
    harness.pump();
    let out = harness.take();
    let configures = frames_with(&out, Interface::XdgToplevel, 0);
    assert_eq!(configures.len(), 1);
    let (_, args) = decode_event(&configures[0], Interface::XdgToplevel, 0);
    assert_eq!(parse_array_u32(&args[2]), Vec::<u32>::new());
    let leaves = frames_with(&out, Interface::WlKeyboard, 2);
    assert_eq!(leaves.len(), 1);
    let (object, args) = decode_event(&leaves[0], Interface::WlKeyboard, 2);
    assert_eq!(object, KEYBOARD);
    assert_eq!(parse_u32(&args[1]), SURFACE);

    harness.inject(RioEvent::Focus { wid: 100, focused: true });
    harness.pump();
    let out = harness.take();
    let configures = frames_with(&out, Interface::XdgToplevel, 0);
    assert_eq!(
        parse_array_u32(&decode_event(&configures[0], Interface::XdgToplevel, 0).1[2]),
        vec![4]
    );
    let enters = frames_with(&out, Interface::WlKeyboard, 1);
    assert_eq!(enters.len(), 1);
    let (object, args) = decode_event(&enters[0], Interface::WlKeyboard, 1);
    assert_eq!(object, KEYBOARD);
    assert_eq!(parse_u32(&args[1]), SURFACE);
}

#[test]
fn host_snarf_becomes_a_data_offer_and_selection() {
    let mut harness = Harness::new();
    harness.map();
    let _ = harness.take();

    harness.inject(RioEvent::Snarf { text: String::from("hello") });
    harness.pump();
    let out = harness.take();

    let data_offers = frames_with(&out, Interface::WlDataDevice, 0);
    assert_eq!(data_offers.len(), 1);
    let (object, args) = decode_event(&data_offers[0], Interface::WlDataDevice, 0);
    assert_eq!(object, DATA_DEVICE);
    let offer = parse_u32(&args[0]);

    let mimes: Vec<String> = frames_with(&out, Interface::WlDataOffer, 0)
        .iter()
        .map(|frame| {
            let (_, args) = decode_event(frame, Interface::WlDataOffer, 0);
            parse_str(&args[0])
        })
        .collect();
    assert_eq!(mimes, vec!["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"]);

    let selections = frames_with(&out, Interface::WlDataDevice, 5);
    assert_eq!(selections.len(), 1);
    let (object, args) = decode_event(&selections[0], Interface::WlDataDevice, 5);
    assert_eq!(object, DATA_DEVICE);
    assert_eq!(parse_u32(&args[0]), offer);
    assert_eq!(harness.bridge.clipboard_text(), Some("hello"));

    harness.bridge.set_guest_clipboard("back").unwrap();
    assert_eq!(harness.bridge.host().snarf_log(), &[String::from("back")]);
}
