//! Logical pointer remapper: design §5 required traces and edge cases.

use r9_desktop_config::{Buttons, Modifiers, MouseBinding, Trigger};
use rio::pointer::{CancelReason, LogicalSample, PhysicalSample, PointerMapper, Provenance, Wheel};

const L: u32 = 1;
const M: u32 = 2;
const R: u32 = 4;
const CTRL: u8 = Modifiers::CTRL;
const ALT: u8 = Modifiers::ALT;
const SHIFT: u8 = Modifiers::SHIFT;
const META: u8 = Modifiers::META;
const WINDOW: u32 = 50;
const SLOP: u32 = 4;

fn bind(mods: u8, phys: u8, target: u8) -> MouseBinding {
    MouseBinding {
        raw: format!("{mods}:{phys}={target}"),
        trigger: Trigger { modifiers: Modifiers(mods), buttons: Buttons(phys) },
        target: Buttons(target),
    }
}

/// The §2 example bindings.
fn example() -> Vec<MouseBinding> {
    vec![
        bind(CTRL, 4, 2),
        bind(ALT, 1, 4),
        bind(SHIFT, 4, 3),
        bind(META, 1, 5),
        bind(0, 5, 2),
        bind(CTRL | ALT, 2, 1),
    ]
}

fn mapper(bindings: &[MouseBinding]) -> PointerMapper {
    PointerMapper::from_bindings(bindings, WINDOW, SLOP)
}

fn s(x: i32, y: i32, buttons: u32, mods: u8, at: u64) -> PhysicalSample {
    PhysicalSample { x, y, buttons, modifiers: Some(Modifiers(mods)), at }
}

fn masks(out: &[LogicalSample]) -> Vec<u8> {
    out.iter().map(|o| o.buttons).collect()
}

/// Feeds samples (and ticks before each) and collects the logical masks.
fn run(m: &mut PointerMapper, samples: &[PhysicalSample]) -> Vec<LogicalSample> {
    let mut out = Vec::new();
    for sample in samples {
        out.extend(m.tick(sample.at));
        out.extend(m.feed(*sample));
    }
    out
}

/// Ordered downs B1→B2→B3 then reverse ups for a mask pressed and released at once.
fn staged(mask: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc = 0;
    for bit in [1, 2, 4] {
        if mask & bit != 0 {
            acc |= bit;
            out.push(acc);
        }
    }
    for bit in [4, 2, 1] {
        if mask & bit != 0 {
            acc &= !bit;
            out.push(acc);
        }
    }
    out
}

fn prime(m: &mut PointerMapper) {
    assert_eq!(masks(&m.feed(s(0, 0, 0, 0, 0))), vec![0]);
}

#[test]
fn ctrl_right_then_ctrl_up_then_move() {
    for bindings in [vec![bind(CTRL, 4, 2)], example()] {
        let mut m = mapper(&bindings);
        prime(&mut m);
        let out = run(
            &mut m,
            &[
                s(0, 0, 0, CTRL, 10),
                s(0, 0, R, CTRL, 20),
                s(0, 0, R, 0, 200),
                s(9, 9, R, 0, 210),
                s(9, 9, 0, 0, 220),
            ],
        );
        assert_eq!(masks(&out), vec![2, 2, 0]);
        assert_eq!((out[1].x, out[1].y), (9, 9));
    }
}

#[test]
fn ctrl_right_released_before_ctrl() {
    for bindings in [vec![bind(CTRL, 4, 2)], example()] {
        let mut m = mapper(&bindings);
        prime(&mut m);
        let out = run(
            &mut m,
            &[
                s(0, 0, 0, CTRL, 10),
                s(0, 0, R, CTRL, 20),
                s(0, 0, 0, CTRL, 200),
                s(0, 0, 0, 0, 210),
            ],
        );
        assert_eq!(masks(&out), vec![2, 0]);
    }
}

#[test]
fn right_down_then_ctrl_stays_b3() {
    for bindings in [vec![bind(CTRL, 4, 2)], example()] {
        let mut m = mapper(&bindings);
        prime(&mut m);
        let out = run(
            &mut m,
            &[
                s(0, 0, R, 0, 10),
                s(0, 0, R, CTRL, 20),
                s(0, 0, R, CTRL, 200),
                s(0, 0, 0, CTRL, 210),
            ],
        );
        assert_eq!(masks(&out), vec![4, 0]);
    }
}

#[test]
fn quick_left_right_either_order_is_middle() {
    for (first, second) in [(L, R), (R, L)] {
        for release in [first, second] {
            let mut m = mapper(&example());
            prime(&mut m);
            let out = run(
                &mut m,
                &[
                    s(0, 0, first, 0, 10),
                    s(0, 0, L | R, 0, 30),
                    s(0, 0, (L | R) & !release, 0, 100),
                    s(0, 0, 0, 0, 120),
                ],
            );
            assert_eq!(masks(&out), vec![2, 0], "first={first} release={release}");
        }
    }
}

#[test]
fn simultaneous_left_right_is_middle() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, L | R, 0, 10), s(0, 0, 0, 0, 90)]);
    assert_eq!(masks(&out), vec![2, 0]);
}

#[test]
fn delayed_left_then_right() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(
        &mut m,
        &[s(0, 0, L, 0, 10), s(0, 0, L | R, 0, 200), s(0, 0, L, 0, 300), s(0, 0, 0, 0, 400)],
    );
    assert_eq!(masks(&out), vec![1, 5, 1, 0]);
}

#[test]
fn cut_and_paste_targets() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, R, SHIFT, 10), s(0, 0, 0, SHIFT, 30)]);
    assert_eq!(masks(&out), vec![1, 3, 1, 0]);

    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, L, META, 10), s(0, 0, L, META, 200), s(0, 0, 0, 0, 300)]);
    assert_eq!(masks(&out), vec![1, 5, 1, 0]);
}

#[test]
fn left_held_then_ctrl_right() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(
        &mut m,
        &[
            s(0, 0, L, 0, 10),
            s(0, 0, L, CTRL, 200),
            s(0, 0, L | R, CTRL, 210),
            s(0, 0, L, CTRL, 300),
            s(0, 0, 0, 0, 400),
        ],
    );
    assert_eq!(masks(&out), vec![1, 3, 1, 0]);
}

#[test]
fn two_inputs_mapped_to_b2_share_one_edge() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(
        &mut m,
        &[
            s(0, 0, R, CTRL, 10),
            s(0, 0, R, CTRL, 200),
            s(0, 0, R | M, CTRL, 210),
            s(0, 0, M, CTRL, 300),
            s(0, 0, 0, CTRL, 400),
        ],
    );
    assert_eq!(masks(&out), vec![2, 0]);
}

#[test]
fn physical_middle_is_middle() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, M, 0, 10), s(0, 0, 0, 0, 20)]);
    assert_eq!(masks(&out), vec![2, 0]);
    assert_eq!(m.next_deadline(), None);
}

#[test]
fn every_trigger_and_target() {
    for mods in 0..16u8 {
        for phys in 1..8u8 {
            for target in 1..8u8 {
                let mut m = mapper(&[bind(mods, phys, target)]);
                prime(&mut m);
                let out = run(&mut m, &[s(0, 0, phys.into(), mods, 10), s(0, 0, 0, mods, 500)]);
                assert_eq!(masks(&out), staged(target), "mods={mods} phys={phys} target={target}");

                if mods != 0 {
                    let other = mods ^ 1;
                    let mut m = mapper(&[bind(mods, phys, target)]);
                    prime(&mut m);
                    let out =
                        run(&mut m, &[s(0, 0, phys.into(), other, 10), s(0, 0, 0, other, 500)]);
                    assert_eq!(masks(&out), staged(phys), "mods={mods} other={other} phys={phys}");
                }
            }
        }
    }
}

#[test]
fn unmodified_binding_is_fallback_for_any_modifiers() {
    let mut m = mapper(&[bind(0, 4, 2)]);
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, R, CTRL | SHIFT, 10), s(0, 0, 0, 0, 20)]);
    assert_eq!(masks(&out), vec![2, 0]);
}

#[test]
fn exact_modifiers_beat_unmodified() {
    let mut m = mapper(&[bind(0, 4, 2), bind(ALT, 4, 1)]);
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, R, ALT, 10), s(0, 0, 0, 0, 20)]);
    assert_eq!(masks(&out), vec![1, 0]);
}

#[test]
fn stationary_timeout_via_tick() {
    let mut m = mapper(&example());
    prime(&mut m);
    assert!(m.feed(s(3, 3, L, 0, 100)).is_empty());
    assert_eq!(m.next_deadline(), Some(100 + u64::from(WINDOW)));
    assert!(m.tick(149).is_empty());
    let out = m.tick(150);
    assert_eq!(masks(&out), vec![1]);
    assert_eq!((out[0].x, out[0].y), (3, 3));
    assert_eq!(m.next_deadline(), None);
    assert_eq!(masks(&m.feed(s(3, 3, 0, 0, 400))), vec![0]);
}

#[test]
fn deadline_also_checked_on_late_sample() {
    let mut m = mapper(&example());
    prime(&mut m);
    assert!(m.feed(s(0, 0, L, 0, 10)).is_empty());
    let out = m.feed(s(0, 0, L | R, 0, 500));
    assert_eq!(masks(&out), vec![1, 5]);
}

#[test]
fn drag_beyond_slop_commits_at_origin() {
    let mut m = mapper(&example());
    prime(&mut m);
    assert!(m.feed(s(10, 10, L, 0, 10)).is_empty());
    assert!(m.feed(s(12, 11, L, 0, 12)).is_empty());
    let out = m.feed(s(20, 10, L, 0, 14));
    assert_eq!(masks(&out), vec![1, 1]);
    assert_eq!((out[0].x, out[0].y), (10, 10));
    assert_eq!((out[1].x, out[1].y), (20, 10));
    assert_eq!(m.next_deadline(), None);
    assert_eq!(masks(&m.feed(s(20, 10, L | R, 0, 16))), vec![5]);
}

#[test]
fn rapid_repeats_and_double_click_survive() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(
        &mut m,
        &[
            s(0, 0, L, 0, 10),
            s(0, 0, 0, 0, 20),
            s(0, 0, L, 0, 30),
            s(0, 0, 0, 0, 40),
            s(0, 0, L, 0, 41),
            s(0, 0, 0, 0, 42),
        ],
    );
    assert_eq!(masks(&out), vec![1, 0, 1, 0, 1, 0]);
}

#[test]
fn duplicate_downs_and_ups_are_ignored() {
    let mut m = mapper(&[]);
    prime(&mut m);
    let out = run(
        &mut m,
        &[s(0, 0, L, 0, 1), s(0, 0, L, 0, 2), s(0, 0, L, 0, 3), s(0, 0, 0, 0, 4), s(0, 0, 0, 0, 5)],
    );
    assert_eq!(masks(&out), vec![1, 0]);
}

#[test]
fn modifier_changes_and_loss_never_toggle() {
    let mut m = mapper(&example());
    prime(&mut m);
    let mut out = run(&mut m, &[s(0, 0, R, CTRL, 10), s(0, 0, R, CTRL, 200)]);
    for mods in [0, ALT, SHIFT, META, CTRL | ALT] {
        out.extend(m.feed(s(0, 0, R, mods, 300)));
    }
    out.extend(m.feed(PhysicalSample { x: 0, y: 0, buttons: R, modifiers: None, at: 310 }));
    out.extend(m.feed(s(0, 0, 0, 0, 320)));
    assert_eq!(masks(&out), vec![2, 0]);
}

#[test]
fn multi_physical_group_releases_on_first_up_without_tail_click() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(
        &mut m,
        &[
            s(0, 0, L | R, 0, 10),
            s(0, 0, R, 0, 100),
            s(5, 5, R, 0, 110),
            s(5, 5, 0, 0, 200),
            s(5, 5, R, 0, 300),
        ],
    );
    assert_eq!(masks(&out), vec![2, 0, 0]);
    assert_eq!((out[2].x, out[2].y), (5, 5));
    assert_eq!(m.next_deadline(), Some(350));
}

#[test]
fn incompatible_down_commits_then_starts_new_group() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, L, 0, 10), s(1, 0, L | M, 0, 20), s(1, 0, 0, 0, 30)]);
    assert_eq!(masks(&out), vec![1, 3, 1, 0]);
    assert_eq!((out[0].x, out[1].x), (0, 1));
}

#[test]
fn unmatched_singles_replay_in_order_at_original_coordinates() {
    let mut m = mapper(&[bind(0, 7, 4)]);
    prime(&mut m);
    let out = run(&mut m, &[s(1, 1, R, 0, 10), s(2, 2, R | L, 0, 20), s(3, 3, R | L, 0, 100)]);
    assert_eq!(masks(&out), vec![4, 5, 5]);
    assert_eq!((out[0].x, out[1].x, out[2].x), (1, 2, 3));
}

#[test]
fn longest_set_then_exact_modifiers() {
    let mut m = mapper(&[bind(0, 5, 2), bind(CTRL, 5, 1), bind(0, 7, 4), bind(CTRL, 4, 5)]);
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, R, CTRL, 10), s(0, 0, R | L, 0, 20), s(0, 0, 0, 0, 200)]);
    assert_eq!(masks(&out), vec![1, 0]);

    let mut m = mapper(&[bind(0, 5, 2), bind(CTRL, 5, 1), bind(0, 7, 4)]);
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, R | L, CTRL, 10), s(0, 0, 7, CTRL, 20), s(0, 0, 0, 0, 200)]);
    assert_eq!(masks(&out), vec![4, 0]);
}

#[test]
fn zero_window_accepts_only_simultaneous_chords() {
    let mut m = PointerMapper::from_bindings(&example(), 0, SLOP);
    prime(&mut m);
    let out = run(&mut m, &[s(0, 0, L, 0, 10), s(0, 0, L | R, 0, 10), s(0, 0, 0, 0, 11)]);
    assert_eq!(masks(&out), vec![1, 5, 1, 0]);
    assert_eq!(m.next_deadline(), None);
    let out = run(&mut m, &[s(0, 0, L | R, 0, 20), s(0, 0, 0, 0, 21)]);
    assert_eq!(masks(&out), vec![2, 0]);
}

#[test]
fn cancel_mid_chord_discards_and_suppresses_until_neutral() {
    let mut m = mapper(&example());
    prime(&mut m);
    assert!(m.feed(s(0, 0, L, 0, 10)).is_empty());
    assert!(m.cancel(CancelReason::FocusLoss).is_empty());
    assert_eq!(m.next_deadline(), None);
    let out = run(&mut m, &[s(0, 0, L | R, 0, 20), s(0, 0, R, 0, 30), s(0, 0, 0, 0, 40)]);
    assert!(masks(&out).is_empty());
    let out = run(&mut m, &[s(0, 0, M, 0, 50), s(0, 0, 0, 0, 60)]);
    assert_eq!(masks(&out), vec![2, 0]);
}

#[test]
fn cancel_while_held_emits_final_zero() {
    for reason in [
        CancelReason::SequenceGap,
        CancelReason::Disconnect,
        CancelReason::FocusLoss,
        CancelReason::CaptureDestroyed,
        CancelReason::Reset,
        CancelReason::Shutdown,
    ] {
        let mut m = mapper(&example());
        prime(&mut m);
        assert_eq!(masks(&m.feed(s(0, 0, R, SHIFT, 10))), Vec::<u8>::new());
        assert_eq!(masks(&m.tick(100)), vec![1, 3]);
        assert_eq!(masks(&m.cancel(reason)), vec![0]);
        assert_eq!(m.buttons(), 0);
        let out = m.feed(s(4, 4, R, SHIFT, 110));
        assert_eq!(masks(&out), vec![0]);
        assert!(m.feed(s(4, 4, 0, 0, 120)).is_empty());
        assert!(m.is_neutral());
    }
}

#[test]
fn no_modifier_source_falls_back_and_warns_once() {
    let mut m = mapper(&example());
    let none = |x, b, at| PhysicalSample { x, y: 0, buttons: b, modifiers: None, at };
    let out = run(&mut m, &[none(0, 0, 0), none(0, R, 10), none(0, R, 200), none(0, 0, 210)]);
    assert_eq!(masks(&out), vec![0, 4, 0]);
    assert!(m.take_modifier_warning());
    assert!(!m.take_modifier_warning());
    let out = run(&mut m, &[none(0, L, 300), none(0, L | R, 310), none(0, 0, 320)]);
    assert_eq!(masks(&out), vec![2, 0]);
    assert!(!m.take_modifier_warning());

    let mut quiet = mapper(&[bind(0, 5, 2)]);
    let _ = quiet.feed(none(0, 0, 0));
    assert!(!quiet.take_modifier_warning());
}

#[test]
fn zero_bindings_is_identity_with_zero_latency() {
    let mut m = mapper(&[]);
    prime(&mut m);
    for b in 1..8u32 {
        let out = m.feed(s(0, 0, b, 0, 10));
        assert_eq!(out.last().map(|o| u32::from(o.buttons)), Some(b));
        assert_eq!(m.next_deadline(), None);
        assert_eq!(masks(&m.feed(s(0, 0, 0, 0, 11))).last(), Some(&0));
    }
    let out = run(
        &mut m,
        &[s(0, 0, L, 0, 20), s(0, 0, L | R, 0, 21), s(0, 0, L, 0, 22), s(0, 0, 0, 0, 23)],
    );
    assert_eq!(masks(&out), vec![1, 5, 1, 0]);
}

#[test]
fn motion_only_when_moved() {
    let mut m = mapper(&[]);
    prime(&mut m);
    assert!(m.feed(s(0, 0, 0, CTRL, 1)).is_empty());
    let out = m.feed(s(1, 2, 0, 0, 2));
    assert_eq!(out, vec![LogicalSample { x: 1, y: 2, buttons: 0, wheel: None }]);
}

#[test]
fn wheel_is_split_and_follows_edges() {
    let mut m = mapper(&example());
    prime(&mut m);
    let out = m.feed(s(0, 0, M | 8, 0, 10));
    assert_eq!(
        out,
        vec![
            LogicalSample { x: 0, y: 0, buttons: 2, wheel: None },
            LogicalSample { x: 0, y: 0, buttons: 2, wheel: Some(Wheel::Up) },
            LogicalSample { x: 0, y: 0, buttons: 2, wheel: None },
        ]
    );
    assert_eq!(out[1].wire_buttons(), 2 | 8);
    assert!(m.feed(s(0, 0, M, 0, 11)).is_empty());
    let out = m.feed(s(0, 0, 16, 0, 12));
    assert_eq!(masks(&out), vec![0, 0, 0]);
    assert_eq!(out[1].wheel, Some(Wheel::Down));
    assert_eq!(out[1].wire_buttons(), 16);
}

#[test]
fn logical_provenance_bypasses_remapping() {
    let mut m = mapper(&example());
    assert_eq!(m.provenance(), Provenance::Physical);
    assert!(m.set_provenance(Provenance::Logical).is_empty());
    let out = run(
        &mut m,
        &[s(0, 0, 5, CTRL, 10), s(0, 0, 5, CTRL, 11), s(0, 0, 5 | 8, 0, 12), s(0, 0, 0, 0, 13)],
    );
    assert_eq!(masks(&out), vec![5, 5, 5, 0]);
    assert_eq!(out[2].wheel, Some(Wheel::Up));
    assert_eq!(m.next_deadline(), None);
    assert!(!m.take_modifier_warning());

    let _ = m.feed(s(0, 0, 4, 0, 20));
    assert_eq!(masks(&m.set_provenance(Provenance::Physical)), vec![0]);
}

#[test]
fn multi_button_triggers_collect_sequential_downs() {
    for mods in 0..16u8 {
        for phys in [3u8, 5, 6, 7] {
            for order in [[1u8, 2, 4], [4, 2, 1]] {
                let mut m = mapper(&[bind(mods, phys, 2)]);
                prime(&mut m);
                let mut held = 0u32;
                let mut out = Vec::new();
                for (i, bit) in order.iter().filter(|b| phys & **b != 0).enumerate() {
                    held |= u32::from(*bit);
                    out.extend(run(&mut m, &[s(0, 0, held, mods, 10 + i as u64)]));
                }
                out.extend(run(&mut m, &[s(0, 0, 0, 0, 30)]));
                assert_eq!(masks(&out), vec![2, 0], "mods={mods} phys={phys} order={order:?}");
            }
        }
    }
}

#[test]
fn wheel_during_pending_chord_commits_press_first() {
    let mut m = mapper(&[bind(0, 5, 2)]);
    prime(&mut m);
    assert!(m.feed(s(0, 0, L, 0, 10)).is_empty());
    let out = m.feed(s(0, 0, L | 8, 0, 20));
    assert_eq!(masks(&out), vec![1, 1, 1]);
    assert_eq!(out.iter().map(LogicalSample::wire_buttons).collect::<Vec<_>>(), vec![1, 9, 1]);
    assert_eq!(m.next_deadline(), None);
    assert!(m.tick(100).is_empty());
    assert_eq!(masks(&m.feed(s(0, 0, 0, 0, 110))), vec![0]);
}

#[test]
fn modifier_warning_survives_rebuild() {
    let spec = r9_desktop_config::InputSpec {
        bindings: example(),
        chord_window_ms: WINDOW,
        chord_slop_px: SLOP,
        lines_per_step: r9_desktop_config::ScrollStep::Lines(3),
        invert: false,
        follows_pointer: true,
        wheel_enable: true,
    };
    let none = PhysicalSample { x: 0, y: 0, buttons: 0, modifiers: None, at: 0 };
    let mut m = PointerMapper::new(&spec);
    let _ = m.feed(none);
    assert!(m.take_modifier_warning());
    let mut rebuilt = m.rebuild(&spec);
    let _ = rebuilt.feed(none);
    assert!(!rebuilt.take_modifier_warning());
    let mut fresh = PointerMapper::new(&spec);
    let _ = fresh.feed(none);
    assert!(fresh.take_modifier_warning());
}

type Step = (u64, u32, i32);
const UP: u32 = 8;

/// H21: the evidence harness's §5 traces as a legacy `/dev/mouse` source delivers them
/// (no modifier snapshot; key events make no pointer record), with the legacy expectation
/// and the no-wheel one (`LEGACY_EXPECT` and `NOWHEEL_EXPECT` in nix/gates/desktop-evidence-qmp.py).
const LEGACY_TRACES: &[(&str, &[Step], &str, &str)] = &[
    ("ctrl-right-ctrlup-move", &[(0, R, 0), (132, R, 12), (144, 0, 12)], "4,0", "4,0"),
    ("ctrl-right-rightup-first", &[(0, R, 0), (72, 0, 0)], "4,0", "4,0"),
    ("right-then-ctrl", &[(0, R, 0), (192, 0, 0)], "4,0", "4,0"),
    ("left-right-quick", &[(0, L | R, 0), (80, L, 0), (92, 0, 0)], "2,0", "2,0"),
    ("right-left-quick", &[(0, L | R, 0), (80, R, 0), (92, 0, 0)], "2,0", "2,0"),
    (
        "left-delayed-right",
        &[(0, L, 0), (212, L | R, 0), (304, L, 0), (376, 0, 0)],
        "1,5,1,0",
        "1,5,1,0",
    ),
    ("shift-right-cut", &[(0, R, 0), (92, 0, 0)], "4,0", "4,0"),
    ("meta-left-paste", &[(0, L, 0), (92, 0, 0)], "1,0", "1,0"),
    (
        "left-held-ctrl-right",
        &[(0, L, 0), (174, L | R, 0), (266, L, 0), (338, 0, 0)],
        "1,5,1,0",
        "1,5,1,0",
    ),
    ("alt-left-b3", &[(0, L, 0), (92, 0, 0)], "1,0", "1,0"),
    ("ctrl-alt-middle-b1", &[(0, M, 0), (104, 0, 0)], "2,0", "2,0"),
    ("physical-middle", &[(0, M, 0), (80, 0, 0)], "2,0", "2,0"),
    ("wheel-up", &[(0, UP, 0), (12, 0, 0)], "8,0", "(none)"),
    ("wheel-left-held", &[(0, L, 0), (80, L | UP, 0), (92, L, 0), (152, 0, 0)], "1,9,1,0", "1,0"),
];

/// Deduplicated wire masks per trace (before rio's scroll inversion) and the
/// modifier-warning count; `strip` removes 8/16 from every sample first, as the
/// evidence `wheelstrip` filter does to `/dev/mouse`.
fn legacy_traces(m: &mut PointerMapper, strip: bool) -> (Vec<String>, usize) {
    let mut warnings = 0;
    let mut base = 1_000;
    let mut all = Vec::new();
    for (name, steps, _, _) in LEGACY_TRACES {
        let mut wire: Vec<i32> = Vec::new();
        let mut moved = false;
        for &(dt, buttons, x) in std::iter::once(&(0, 0, -5)).chain(steps.iter()) {
            let at = base + dt;
            let buttons = if strip { buttons & !24 } else { buttons };
            let mut out = m.tick(at);
            out.extend(m.feed(PhysicalSample { x, y: 0, buttons, modifiers: None, at }));
            warnings += usize::from(m.take_modifier_warning());
            for b in out.iter().map(LogicalSample::wire_buttons) {
                if wire.last() == Some(&b) {
                    moved |= b != 0;
                } else {
                    wire.push(b);
                }
            }
        }
        while wire.first() == Some(&0) {
            wire.remove(0);
        }
        let got: Vec<String> = wire.iter().map(i32::to_string).collect();
        all.push(if got.is_empty() { "(none)".to_owned() } else { got.join(",") });
        assert_eq!(moved, *name == "ctrl-right-ctrlup-move", "{name}: held motion");
        assert!(m.is_neutral(), "{name}: stuck buttons");
        base += 1_000;
    }
    (all, warnings)
}

#[test]
fn legacy_source_runs_the_evidence_traces_without_modifiers() {
    let mut m = PointerMapper::from_bindings(&example(), 55, SLOP);
    let (got, warnings) = legacy_traces(&mut m, false);
    for ((name, _, expect, _), got) in LEGACY_TRACES.iter().zip(&got) {
        assert_eq!(got, expect, "{name}");
    }
    assert_eq!(warnings, 1, "one modifier-bindings-ignored warning");
}

/// The H21 no-wheel case (`wheelstrip` over `/dev/mouse`) and `wheel.enable = false`
/// on the unfiltered stream give the same logical stream: no pulse, edges unchanged.
#[test]
fn stripped_legacy_stream_and_wheel_off_both_run_the_nowheel_traces() {
    let off = spec_with(|s| s.wheel_enable = false);
    for (mut m, strip) in [
        (PointerMapper::from_bindings(&example(), 55, SLOP), true),
        (PointerMapper::new(&off), false),
    ] {
        let (got, _) = legacy_traces(&mut m, strip);
        for ((name, _, _, expect), got) in LEGACY_TRACES.iter().zip(&got) {
            assert_eq!(got, expect, "{name} strip={strip}");
        }
    }
}

fn spec_with(edit: impl FnOnce(&mut r9_desktop_config::InputSpec)) -> r9_desktop_config::InputSpec {
    let mut spec = r9_desktop_config::InputSpec {
        bindings: example(),
        chord_window_ms: 55,
        chord_slop_px: SLOP,
        lines_per_step: r9_desktop_config::ScrollStep::Lines(1),
        invert: false,
        follows_pointer: true,
        wheel_enable: true,
    };
    edit(&mut spec);
    spec
}

#[test]
fn wheel_off_drops_detents_for_physical_and_logical_provenance() {
    let off = spec_with(|s| s.wheel_enable = false);
    let mut m = PointerMapper::new(&off);
    prime(&mut m);
    assert!(m.feed(s(0, 0, 8, 0, 5)).is_empty(), "a detent alone is no sample");
    assert!(m.feed(s(0, 0, 16, 0, 6)).is_empty());
    let out = m.feed(s(0, 0, M | 8, 0, 10));
    assert_eq!(out, vec![LogicalSample { x: 0, y: 0, buttons: 2, wheel: None }]);
    assert!(m.feed(s(3, 0, M | 16, 0, 11)).iter().all(|o| o.wheel.is_none() && o.buttons == 2));
    assert_eq!(masks(&m.feed(s(3, 0, 0, 0, 12))), vec![0]);

    assert!(m.set_provenance(Provenance::Logical).is_empty());
    let out = run(&mut m, &[s(0, 0, 5 | 8, 0, 20), s(0, 0, 5 | 16, 0, 21), s(0, 0, 0, 0, 22)]);
    assert!(out.iter().all(|o| o.wheel.is_none()), "{out:?}");
    assert_eq!(out.iter().map(LogicalSample::wire_buttons).collect::<Vec<_>>(), vec![5, 5, 0]);
}

#[test]
fn rebuild_applies_wheel_enable_live() {
    let on = spec_with(|_| {});
    let off = spec_with(|s| s.wheel_enable = false);
    let mut m = PointerMapper::new(&on);
    prime(&mut m);
    assert_eq!(m.feed(s(0, 0, 8, 0, 1))[0].wheel, Some(Wheel::Up));
    let mut m = m.rebuild(&off);
    prime(&mut m);
    assert!(m.feed(s(0, 0, 8, 0, 2)).is_empty());
    let mut m = m.rebuild(&on);
    prime(&mut m);
    assert_eq!(m.feed(s(0, 0, 16, 0, 3))[0].wheel, Some(Wheel::Down));
}
