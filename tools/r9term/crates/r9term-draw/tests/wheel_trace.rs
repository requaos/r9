//! Golden wheel traces: drawterm emits already-translated logical records,
//! one pulse plus restore per detent, so `rio` must not apply them twice.
//! The hardware trace is shared with `rio/tests/scroll.rs`.

use r9term_draw::Point;
use r9term_draw::chord::{
    ChordTuning, MobileChordMachine, P9_BTN_1, P9_BTN_WHEEL_DOWN, P9_BTN_WHEEL_UP,
    Plan9MouseRecord, PointerTool, TouchAction,
};

const WHEEL: i32 = P9_BTN_WHEEL_UP | P9_BTN_WHEEL_DOWN;

fn masks(trace: &[Plan9MouseRecord]) -> Vec<(i32, i32, i32)> {
    trace.iter().map(|r| (r.xy.x, r.xy.y, r.buttons)).collect()
}

fn mouse(
    m: &mut MobileChordMachine,
    action: TouchAction,
    hw: i32,
    out: &mut Vec<Plan9MouseRecord>,
) {
    out.extend_from_slice(m.on_pointer_event(PointerTool::Mouse, action, hw, 0).as_slice());
}

// Every wheel record is one direction, immediately restored at the same point.
fn assert_translated_pairs(trace: &[Plan9MouseRecord]) {
    for (i, r) in trace.iter().enumerate() {
        let wheel = r.buttons & WHEEL;
        if wheel == 0 {
            continue;
        }
        assert_ne!(wheel, WHEEL, "record {i} carries both directions");
        let restore = trace.get(i + 1).expect("pulse without restore");
        assert_eq!(restore.buttons, r.buttons & !WHEEL, "record {i} restore mask");
        assert_eq!(restore.xy, r.xy, "record {i} restore point");
    }
}

#[test]
fn hardware_wheel_with_b1_held_is_one_pulse_and_restore_per_detent() {
    let mut m = MobileChordMachine::new(ChordTuning::default());
    let xy = Point::new(40, 50);
    let mut out = Vec::new();
    mouse(&mut m, TouchAction::Down { pointer_id: 0, xy }, P9_BTN_1, &mut out);
    mouse(&mut m, TouchAction::HoverOrScroll { xy, vscroll_ticks: 1 }, P9_BTN_1, &mut out);
    mouse(&mut m, TouchAction::HoverOrScroll { xy, vscroll_ticks: -1 }, P9_BTN_1, &mut out);
    mouse(&mut m, TouchAction::Up { xy }, 0, &mut out);
    assert_eq!(
        masks(&out),
        vec![(40, 50, 1), (40, 50, 1 | 8), (40, 50, 1), (40, 50, 1 | 16), (40, 50, 1), (40, 50, 0)]
    );
    assert_translated_pairs(&out);
}

#[test]
fn multi_tick_scroll_emits_detents_not_line_counts() {
    let mut m = MobileChordMachine::new(ChordTuning::default());
    let xy = Point::new(7, 9);
    let mut out = Vec::new();
    mouse(&mut m, TouchAction::HoverOrScroll { xy, vscroll_ticks: -5 }, 0, &mut out);
    assert_eq!(masks(&out), vec![(7, 9, 16), (7, 9, 0), (7, 9, 16), (7, 9, 0)]);
    assert_translated_pairs(&out);
}

#[test]
fn two_finger_scroll_emits_translated_pairs_at_the_anchor() {
    let tuning = ChordTuning::default();
    let step = tuning.scroll_step_px;
    let mut m = MobileChordMachine::new(tuning);
    let a = Point::new(100, 100);
    let b = Point::new(140, 100);
    let mid = Point::new(120, 100);
    let mut out = Vec::new();
    let mut touch = |action| {
        out.extend_from_slice(m.on_pointer_event(PointerTool::Finger, action, 0, 0).as_slice());
    };
    touch(TouchAction::Down { pointer_id: 0, xy: a });
    touch(TouchAction::PointerDown { pointer_id: 1, xy: b, total_pointers: 2 });
    let down = Point::new(mid.x, mid.y + step * 2);
    touch(TouchAction::Move { primary_xy: a, centroid_xy: down, total_pointers: 2 });
    let wheel: Vec<_> = out.iter().filter(|r| r.buttons & WHEEL != 0).copied().collect();
    assert!(!wheel.is_empty(), "two-finger drag produced no wheel: {out:?}");
    assert!(wheel.iter().all(|r| r.buttons == P9_BTN_WHEEL_UP && r.xy == mid));
    assert_translated_pairs(&out);
}
