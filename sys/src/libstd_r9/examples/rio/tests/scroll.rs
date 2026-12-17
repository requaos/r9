//! Wheel scroll policy (design §5 "Wheel") and the per-window `scroll` file.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use r9_9p::{Msg, NOFID, VERSION, read_message, write_message};
use r9_desktop_config::{InputSpec, ScrollStep};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use rio::desktop::{DesktopAction, WindowedDesktop};
use rio::pointer::{LogicalSample, PhysicalSample, PointerMapper, Provenance, Wheel};
use rio::scroll::{
    ConsoleView, ScrollPolicy, SharedScroll, WheelContext, WheelOutcome, WheelTarget,
    is_redundant_restore, pulse_records, render_scroll,
};
use rio::windev::{WinDevShared, serve_window_dev};

const A: u32 = 1;
const B: u32 = 2;
const C: u32 = 3;

fn spec(step: ScrollStep, invert: bool, follows_pointer: bool) -> InputSpec {
    InputSpec {
        bindings: Vec::new(),
        chord_window_ms: 0,
        chord_slop_px: 0,
        lines_per_step: step,
        invert,
        follows_pointer,
        wheel_enable: true,
    }
}

fn policy(step: ScrollStep, invert: bool, follows: bool) -> ScrollPolicy {
    ScrollPolicy::new(&spec(step, invert, follows))
}

fn console(visible_rows: usize, scrollback: usize, max_scrollback: usize) -> WheelTarget {
    WheelTarget::Console(ConsoleView { visible_rows, scrollback, max_scrollback })
}

fn ctx(hovered: Option<u32>, focused: Option<u32>) -> WheelContext {
    WheelContext { modal: false, captured: None, hovered, focused }
}

// A is a console with history, B a GUI client, C a console at live.
fn scene(id: u32) -> Option<WheelTarget> {
    match id {
        A => Some(console(25, 10, 100)),
        B => Some(WheelTarget::Gui),
        C => Some(console(25, 0, 100)),
        _ => None,
    }
}

#[test]
fn default_policy_is_one_line_follow_pointer_without_invert() {
    let p = ScrollPolicy::default();
    assert_eq!(p, policy(ScrollStep::Lines(1), false, true));
}

#[test]
fn native_up_moves_toward_older_text_and_down_toward_live() {
    let p = policy(ScrollStep::Lines(3), false, true);
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Up, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: -3 }
    );
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Down, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: 3 }
    );
}

#[test]
fn invert_flips_exactly_once_for_console_and_gui() {
    let p = policy(ScrollStep::Lines(1), true, true);
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Up, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: 1 }
    );
    assert_eq!(
        p.route(&ctx(Some(B), None), Wheel::Up, 0, scene),
        WheelOutcome::ForwardPulse { win: B, wheel: Wheel::Down, held: 0 }
    );
}

#[test]
fn page_is_visible_rows_minus_one_with_a_floor_of_one() {
    let p = policy(ScrollStep::Page, false, true);
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Up, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: -24 }
    );
    for rows in [0, 1, 2] {
        let one = |_| Some(console(rows, 50, 100));
        assert_eq!(
            p.route(&ctx(Some(A), None), Wheel::Up, 0, one),
            WheelOutcome::ConsoleScroll { win: A, delta_rows: -1 },
            "rows {rows}"
        );
    }
}

#[test]
fn huge_steps_saturate_to_history_before_narrowing() {
    let p = policy(ScrollStep::Lines(i64::MAX as u64), false, true);
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Up, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: -90 }
    );
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Down, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: 10 }
    );
    let p = policy(ScrollStep::Lines(u64::MAX), false, true);
    let vast = |_| Some(console(usize::MAX, 0, usize::MAX));
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Up, 0, vast),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: -i32::MAX }
    );
    let p = policy(ScrollStep::Page, false, true);
    assert_eq!(
        p.route(&ctx(Some(A), None), Wheel::Up, 0, vast),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: -i32::MAX }
    );
}

#[test]
fn a_wheel_that_cannot_move_the_console_is_consumed() {
    let p = policy(ScrollStep::Lines(5), false, true);
    assert_eq!(p.route(&ctx(Some(C), None), Wheel::Down, 0, scene), WheelOutcome::Consumed);
    let top = |_| Some(console(25, 100, 100));
    assert_eq!(p.route(&ctx(Some(A), None), Wheel::Up, 0, top), WheelOutcome::Consumed);
}

#[test]
fn follows_pointer_targets_hovered_then_falls_back_to_focus() {
    let p = policy(ScrollStep::Lines(1), false, true);
    assert_eq!(
        p.route(&ctx(Some(B), Some(A)), Wheel::Up, 0, scene),
        WheelOutcome::ForwardPulse { win: B, wheel: Wheel::Up, held: 0 }
    );
    assert_eq!(
        p.route(&ctx(None, Some(A)), Wheel::Up, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: -1 }
    );
    assert_eq!(p.route(&ctx(None, None), Wheel::Up, 0, scene), WheelOutcome::Consumed);
}

#[test]
fn without_follows_pointer_only_the_focused_window_scrolls() {
    let p = policy(ScrollStep::Lines(1), false, false);
    assert_eq!(
        p.route(&ctx(Some(B), Some(A)), Wheel::Up, 0, scene),
        WheelOutcome::ConsoleScroll { win: A, delta_rows: -1 }
    );
    assert_eq!(p.route(&ctx(Some(A), None), Wheel::Up, 0, scene), WheelOutcome::Consumed);
}

#[test]
fn captured_sink_wins_and_keeps_its_held_mask() {
    let p = policy(ScrollStep::Lines(1), false, true);
    let c = WheelContext { modal: false, captured: Some(B), hovered: Some(A), focused: Some(A) };
    assert_eq!(
        p.route(&c, Wheel::Down, 1, scene),
        WheelOutcome::ForwardPulse { win: B, wheel: Wheel::Down, held: 1 }
    );
    // A non-captured target never inherits another sink's held buttons.
    let c = WheelContext { modal: false, captured: None, hovered: Some(B), focused: None };
    assert_eq!(
        p.route(&c, Wheel::Down, 1, scene),
        WheelOutcome::ForwardPulse { win: B, wheel: Wheel::Down, held: 0 }
    );
    let gone = WheelContext { modal: false, captured: Some(99), hovered: Some(A), focused: None };
    assert_eq!(p.route(&gone, Wheel::Up, 1, scene), WheelOutcome::Consumed);
}

#[test]
fn modal_menu_or_grab_consumes_the_wheel() {
    let p = policy(ScrollStep::Lines(1), false, true);
    let c = WheelContext { modal: true, captured: Some(B), hovered: Some(A), focused: Some(A) };
    assert_eq!(p.route(&c, Wheel::Up, 0, scene), WheelOutcome::Consumed);
}

#[test]
fn gui_target_gets_one_pulse_and_a_restore_never_a_console_scroll() {
    let p = policy(ScrollStep::Lines(7), false, true);
    let out = p.route(&ctx(Some(B), Some(B)), Wheel::Up, 0, scene);
    let WheelOutcome::ForwardPulse { win, wheel, held } = out else {
        panic!("expected one forwarded pulse, got {out:?}");
    };
    assert_eq!(win, B);
    let recs = pulse_records(wheel, held, Point::new(5, 6), 42);
    let masks: Vec<i32> = recs.iter().map(|r| r.buttons).collect();
    assert_eq!(masks, vec![8, 0], "detent, not line count: no pulse multiplication");
    assert!(recs.iter().all(|r| r.xy == Point::new(5, 6) && !r.resized));
    let held = pulse_records(Wheel::Down, 5, Point::new(0, 0), 1);
    assert_eq!(held.map(|r| r.buttons), [16 | 5, 5]);
}

#[test]
fn source_restore_after_a_routed_pulse_is_redundant() {
    let mut m = PointerMapper::from_bindings(&[], 0, 0);
    let out = m.feed(PhysicalSample { x: 3, y: 4, buttons: 1 | 8, modifiers: None, at: 0 });
    let pulse = out.iter().position(|s| s.wheel.is_some()).unwrap();
    let restore = out[pulse + 1];
    assert!(is_redundant_restore(&out[pulse], &restore));
    let moved = LogicalSample { x: 9, ..restore };
    assert!(!is_redundant_restore(&out[pulse], &moved));
    let released = LogicalSample { buttons: 0, ..restore };
    assert!(!is_redundant_restore(&out[pulse], &released));
}

// Golden drawterm (r9term-draw) hardware wheel trace, shared with
// tools/r9term/crates/r9term-draw/tests/wheel_trace.rs: (x, y, mask).
const DRAWTERM_WHEEL_TRACE: [(i32, i32, u32); 6] =
    [(40, 50, 1), (40, 50, 1 | 8), (40, 50, 1), (40, 50, 1 | 16), (40, 50, 1), (40, 50, 0)];

#[test]
fn drawterm_wheel_pairs_are_already_translated_and_routed_once() {
    let mut m = PointerMapper::from_bindings(&[], 0, 0);
    let _ = m.set_provenance(Provenance::Logical);
    let p = policy(ScrollStep::Lines(4), false, true);
    let mut pulses = Vec::new();
    let mut last_pulse: Option<LogicalSample> = None;
    let mut forwarded = Vec::new();
    for (i, &(x, y, buttons)) in DRAWTERM_WHEEL_TRACE.iter().enumerate() {
        for s in m.feed(PhysicalSample { x, y, buttons, modifiers: None, at: i as u64 }) {
            if let Some(w) = s.wheel {
                let c =
                    WheelContext { modal: false, captured: Some(B), hovered: None, focused: None };
                let out = p.route(&c, w, s.buttons, scene);
                pulses.push(out);
                if let WheelOutcome::ForwardPulse { wheel, held, .. } = out {
                    forwarded.extend(pulse_records(wheel, held, Point::new(x, y), 0));
                }
                last_pulse = Some(s);
            } else if last_pulse.is_some_and(|p| is_redundant_restore(&p, &s)) {
                last_pulse = None;
            } else {
                forwarded.push(MouseEvent {
                    xy: Point::new(s.x, s.y),
                    buttons: s.wire_buttons(),
                    msec: 0,
                    resized: false,
                });
            }
        }
    }
    assert_eq!(
        pulses,
        vec![
            WheelOutcome::ForwardPulse { win: B, wheel: Wheel::Up, held: 1 },
            WheelOutcome::ForwardPulse { win: B, wheel: Wheel::Down, held: 1 },
        ]
    );
    let masks: Vec<i32> = forwarded.iter().map(|r| r.buttons).collect();
    assert_eq!(masks, vec![1, 9, 1, 17, 1, 0], "same trace out as in: no second pulse or restore");
}

#[test]
fn shared_scroll_renders_lines_or_page_and_updates_everywhere() {
    assert_eq!(render_scroll(ScrollStep::Lines(1)), "1\n");
    assert_eq!(render_scroll(ScrollStep::Lines(i64::MAX as u64)), format!("{}\n", i64::MAX));
    assert_eq!(render_scroll(ScrollStep::Page), "page\n");
    let s = SharedScroll::default();
    assert_eq!(s.get(), ScrollStep::Lines(1));
    let alias = s.clone();
    s.set(ScrollStep::Page);
    assert_eq!(alias.get(), ScrollStep::Page);
    s.set(ScrollStep::Lines(0));
    assert_eq!(alias.get(), ScrollStep::Lines(1), "zero is never a valid step");
}

fn rpc(out: &mut io::PipeWriter, inp: &mut io::PipeReader, msg: Msg) -> Msg {
    let mut buf = vec![0u8; msg.encoded_size().unwrap()];
    let n = msg.encode_into(&mut buf).unwrap();
    write_message(out, &buf[..n]).unwrap();
    out.flush().unwrap();
    let raw = read_message(inp, 65_536).unwrap().unwrap();
    Msg::decode(&raw).unwrap().0
}

fn read_all(out: &mut io::PipeWriter, inp: &mut io::PipeReader, fid: u32, tag: u16) -> Vec<u8> {
    match rpc(out, inp, Msg::Tread { tag, fid, offset: 0, count: 64 }) {
        Msg::Rread { data, .. } => data,
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn windev_scroll_file_is_read_only_and_tracks_the_shared_value() {
    let (mut c_read, s_write) = io::pipe().unwrap();
    let (s_read, mut c_write) = io::pipe().unwrap();
    let shared = Arc::new(WinDevShared::new(
        4,
        "win.4".into(),
        Rectangle::from_coords(0, 0, 100, 100),
        "rc 4".into(),
        Arc::new(Mutex::new(Vec::new())),
    ));
    let source = SharedScroll::new(ScrollStep::Lines(5));
    shared.set_scroll_source(source.clone());
    let srv = Arc::clone(&shared);
    let server = std::thread::spawn(move || {
        let _ = serve_window_dev(s_read, s_write, srv, |_| {});
    });
    let (o, i) = (&mut c_write, &mut c_read);
    assert!(matches!(
        rpc(o, i, Msg::Tversion { tag: 0xffff, msize: 8192, version: VERSION.to_vec() }),
        Msg::Rversion { .. }
    ));
    let attach =
        Msg::Tattach { tag: 1, fid: 1, afid: NOFID, uname: b"glenda".to_vec(), aname: vec![] };
    assert!(matches!(rpc(o, i, attach), Msg::Rattach { .. }));

    let listing = read_dir(o, i);
    assert!(listing.windows(6).any(|w| w == b"scroll"), "scroll is listed in /dev");

    let walk = Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"scroll".to_vec()] };
    assert!(matches!(rpc(o, i, walk), Msg::Rwalk { .. }));
    assert!(matches!(rpc(o, i, Msg::Topen { tag: 3, fid: 2, mode: 1 }), Msg::Rerror { .. }));
    assert!(matches!(rpc(o, i, Msg::Topen { tag: 4, fid: 2, mode: 0 }), Msg::Ropen { .. }));
    assert_eq!(read_all(o, i, 2, 5), b"5\n");
    let write = Msg::Twrite { tag: 6, fid: 2, offset: 0, data: b"9\n".to_vec() };
    assert!(matches!(rpc(o, i, write), Msg::Rerror { .. }));

    source.set(ScrollStep::Page);
    assert_eq!(read_all(o, i, 2, 7), b"page\n", "a reload is visible on the next read");
    assert_eq!(shared.scroll_source().get(), ScrollStep::Page);

    drop(c_write);
    drop(c_read);
    server.join().unwrap();
}

fn read_dir(o: &mut io::PipeWriter, i: &mut io::PipeReader) -> Vec<u8> {
    let walk = Msg::Twalk { tag: 20, fid: 1, newfid: 20, wname: vec![] };
    assert!(matches!(rpc(o, i, walk), Msg::Rwalk { .. }));
    assert!(matches!(rpc(o, i, Msg::Topen { tag: 21, fid: 20, mode: 0 }), Msg::Ropen { .. }));
    let data = match rpc(o, i, Msg::Tread { tag: 22, fid: 20, offset: 0, count: 4096 }) {
        Msg::Rread { data, .. } => data,
        other => panic!("unexpected {other:?}"),
    };
    assert!(matches!(rpc(o, i, Msg::Tclunk { tag: 23, fid: 20 }), Msg::Rclunk { .. }));
    data
}

#[test]
fn windev_scroll_defaults_to_one_line() {
    let shared = WinDevShared::new(
        1,
        "w".into(),
        Rectangle::from_coords(0, 0, 10, 10),
        "l".into(),
        Arc::new(Mutex::new(Vec::new())),
    );
    assert_eq!(shared.scroll_source().get(), ScrollStep::Lines(1));
}

// Pre-existing desktop.rs bug: the console scrolls, then the wheel is also
// forwarded to the GUI client.  E1 fixes desktop.rs by routing through ScrollPolicy.
#[test]
fn desktop_gui_window_wheel_is_not_also_a_console_scroll() {
    let (mut desk, id) = WindowedDesktop::new(Rectangle::from_coords(0, 0, 1024, 768));
    let text: String = (0..400).map(|n| format!("line {n}\n")).collect();
    desk.apply_shell_output(id, &text);
    desk.terms.get_mut(&id).unwrap().gui_active = true;
    desk.terms.get_mut(&id).unwrap().mouse_open = true;
    let rect = desk.wm.window(id).unwrap().rect;
    let mid = Point::new((rect.min.x + rect.max.x) / 2, (rect.min.y + rect.max.y) / 2);
    let (action, _) =
        desk.handle_mouse(MouseEvent { xy: mid, buttons: 8, msec: 1, resized: false });
    assert!(matches!(action, DesktopAction::ForwardMouse { win_id, .. } if win_id == id));
    assert_eq!(desk.terms[&id].scrollback, 0, "GUI wheel must not scroll the console too");
}
