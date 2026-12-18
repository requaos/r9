use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::virtio::{
    CommonCfg, EvdevKeymap, InputEvent, InputPump, InputQueue, InputQueues, InputRole, InputSource,
    MAX_WHEEL_CARRY, MAX_WHEEL_DETENTS, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, MouseSample,
    RingMem, TabletState, input_role,
};

#[derive(Clone)]
struct Mem(Rc<RefCell<Vec<u8>>>);

impl Mem {
    fn new(size: usize) -> Self {
        Self(Rc::new(RefCell::new(vec![0; size])))
    }

    fn write(&self, off: usize, bytes: &[u8]) {
        self.0.borrow_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }
}

impl RingMem for Mem {
    fn read_u16(&self, off: usize) -> u16 {
        u16::from_le_bytes(self.0.borrow()[off..off + 2].try_into().expect("2"))
    }
    fn read_u32(&self, off: usize) -> u32 {
        u32::from_le_bytes(self.0.borrow()[off..off + 4].try_into().expect("4"))
    }
    fn read_u64(&self, off: usize) -> u64 {
        u64::from_le_bytes(self.0.borrow()[off..off + 8].try_into().expect("8"))
    }
    fn write_u16(&self, off: usize, value: u16) {
        self.write(off, &value.to_le_bytes());
    }
    fn write_u32(&self, off: usize, value: u32) {
        self.write(off, &value.to_le_bytes());
    }
    fn write_u64(&self, off: usize, value: u64) {
        self.write(off, &value.to_le_bytes());
    }
    fn fence(&self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

#[test]
fn event_queue_reaps_decodes_and_reposts() {
    let used = Mem::new(6 + 8 * 2);
    let event = InputQueue::new(Mem::new(16 * 2), Mem::new(6 + 2 * 2), used.clone(), 2)
        .expect("event queue");
    let buffers = vec![(Mem::new(4096), 0x4000_0000), (Mem::new(4096), 0x4000_1000)];
    let event_buffer = buffers[0].0.clone();
    let mut queues = InputQueues::new(event, buffers, Mem::new(64), 8).expect("queues");
    queues.post_all().expect("post event buffers");

    event_buffer.write_u16(0, 1);
    event_buffer.write_u16(2, 30);
    event_buffer.write_u32(4, 1);
    used.write(4, &0u32.to_le_bytes());
    used.write(8, &8u32.to_le_bytes());
    used.write(2, &1u16.to_le_bytes());
    assert_eq!(queues.poll().expect("poll"), Some(InputEvent { typ: 1, code: 30, value: 1 }));
    assert_eq!(queues.poll().expect("empty"), None);
}

#[test]
fn evdev_keys_honor_shift_control_and_release() {
    let mut map = EvdevKeymap::default();
    assert_eq!(map.map(key(30, 1)), Some('a'));
    assert_eq!(map.map(key(30, 0)), None);
    map.map(key(42, 1));
    assert_eq!(map.map(key(30, 1)), Some('A'));
    assert_eq!(map.map(key(2, 1)), Some('!'));
    map.map(key(42, 0));
    map.map(key(29, 1));
    assert_eq!(map.map(key(46, 1)), Some('\x03'));
    map.map(key(29, 0));
    assert_eq!(map.map(key(28, 1)), Some('\n'));
    assert_eq!(map.map(key(14, 1)), Some('\x08'));
    let letters: Vec<char> = [34, 38, 18, 49, 32, 30]
        .into_iter()
        .filter_map(|code| map.map(key(code, 1)))
        .collect();
    assert_eq!(letters, ['g', 'l', 'e', 'n', 'd', 'a']);
}

#[test]
fn tablet_scales_absolute_axes_and_plan9_buttons() {
    let mut tablet = TabletState::default();
    let mut out = Vec::new();
    let mut emit = |x, y, b| out.push((x, y, b));
    tablet.apply(InputEvent { typ: 3, code: 0, value: 32767 }, 1280, 800, &mut emit);
    tablet.apply(InputEvent { typ: 3, code: 1, value: 16384 }, 1280, 800, &mut emit);
    tablet.apply(InputEvent { typ: 1, code: 0x110, value: 1 }, 1280, 800, &mut emit);
    tablet.apply(InputEvent { typ: 1, code: 0x111, value: 1 }, 1280, 800, &mut emit);
    assert_eq!((tablet.x, tablet.y, tablet.buttons), (1279, 400, 5));
    tablet.apply(InputEvent { typ: 1, code: 0x110, value: 0 }, 1280, 800, &mut emit);
    assert_eq!(tablet.buttons, 4);
    tablet.apply(InputEvent { typ: 3, code: 0, value: -1 }, 1280, 800, &mut emit);
    assert_eq!(tablet.x, 0);
    assert_eq!(out, [(1279, 400, 1), (1279, 400, 5), (1279, 400, 4)]);
}

fn key(code: u16, value: i32) -> InputEvent {
    InputEvent { typ: 1, code, value }
}

const SYN: InputEvent = InputEvent { typ: 0, code: 0, value: 0 };

fn wheel(value: i32) -> InputEvent {
    InputEvent { typ: 2, code: 8, value }
}

fn hires(value: i32) -> InputEvent {
    InputEvent { typ: 2, code: 11, value }
}

fn run_tablet(tablet: &mut TabletState, events: &[InputEvent]) -> Vec<(i32, i32, i32)> {
    let mut out = Vec::new();
    let mut emit = |x, y, b| out.push((x, y, b));
    tablet.begin_round(&mut emit);
    for &event in events {
        tablet.apply(event, 1024, 768, &mut emit);
    }
    tablet.flush_motion(&mut emit);
    out
}

#[test]
fn evdev_left_right_modifiers_release_independently() {
    let mut map = EvdevKeymap::default();
    map.map(key(42, 1));
    map.map(key(54, 1));
    map.map(key(54, 0));
    assert_eq!(map.map(key(30, 1)), Some('A'));
    map.map(key(29, 1));
    map.map(key(97, 1));
    map.map(key(29, 0));
    assert_eq!(map.map(key(46, 1)), Some('\x03'));
    assert_eq!(map.mods(), MOD_CTRL | MOD_SHIFT);
    map.map(key(97, 0));
    map.map(key(42, 0));
    assert_eq!(map.mods(), 0);
    assert_eq!(map.map(key(30, 1)), Some('a'));
}

#[test]
fn evdev_meta_alt_repeats_and_reset() {
    let mut map = EvdevKeymap::default();
    assert_eq!(map.map(key(125, 1)), None);
    assert_eq!(map.mods(), MOD_META);
    assert_eq!(map.map(key(30, 1)), Some('a'));
    map.map(key(126, 1));
    map.map(key(125, 0));
    assert_eq!(map.mods(), MOD_META);
    map.map(key(100, 1));
    assert_eq!(map.mods(), MOD_META | MOD_ALT);
    assert_eq!(map.map(key(30, 1)), None);
    // A repeat neither presses nor releases a modifier, but still repeats a rune.
    map.map(key(100, 0));
    map.map(key(42, 2));
    assert_eq!(map.mods(), MOD_META);
    assert_eq!(map.map(key(30, 2)), Some('a'));
    map.map(key(42, 1));
    map.map(key(42, 2));
    assert_eq!(map.mods(), MOD_META | MOD_SHIFT);
    map.reset();
    assert_eq!(map.mods(), 0);
    map.map(key(29, 1));
    map.map(InputEvent { typ: 0, code: 3, value: 0 });
    assert_eq!(map.mods(), 0);
}

#[test]
fn wheel_detents_pulse_up_and_down_around_the_held_mask() {
    let mut tablet = TabletState::default();
    assert_eq!(run_tablet(&mut tablet, &[wheel(1), SYN]), [(0, 0, 8), (0, 0, 0)]);
    assert_eq!(run_tablet(&mut tablet, &[wheel(-1), SYN]), [(0, 0, 16), (0, 0, 0)]);
    run_tablet(&mut tablet, &[key(0x110, 1), SYN]);
    let three = run_tablet(&mut tablet, &[wheel(-3), SYN]);
    assert_eq!(three, [(0, 0, 17), (0, 0, 1), (0, 0, 17), (0, 0, 1), (0, 0, 17), (0, 0, 1)]);
    let up = run_tablet(&mut tablet, &[wheel(3), SYN]);
    assert_eq!(up, [(0, 0, 9), (0, 0, 1), (0, 0, 9), (0, 0, 1), (0, 0, 9), (0, 0, 1)]);
}

#[test]
fn wheel_waits_for_syn_and_drops_a_dropped_frame() {
    let mut tablet = TabletState::default();
    assert!(run_tablet(&mut tablet, &[wheel(1)]).is_empty());
    assert_eq!(run_tablet(&mut tablet, &[SYN]), [(0, 0, 8), (0, 0, 0)]);
    let dropped = [wheel(2), InputEvent { typ: 0, code: 3, value: 0 }, SYN];
    assert!(run_tablet(&mut tablet, &dropped).is_empty());
}

#[test]
fn wheel_hi_res_carries_residue_and_suppresses_coarse_ticks() {
    let mut tablet = TabletState::default();
    assert!(run_tablet(&mut tablet, &[hires(60), SYN]).is_empty());
    assert_eq!(run_tablet(&mut tablet, &[hires(60), SYN]), [(0, 0, 8), (0, 0, 0)]);
    assert_eq!(run_tablet(&mut tablet, &[hires(120), wheel(1), SYN]).len(), 2);
    assert_eq!(run_tablet(&mut tablet, &[wheel(1), hires(-120), SYN]), [(0, 0, 16), (0, 0, 0)]);
    assert!(run_tablet(&mut tablet, &[hires(-90), SYN]).is_empty());
    assert!(run_tablet(&mut tablet, &[hires(60), SYN]).is_empty());
    assert_eq!(run_tablet(&mut tablet, &[hires(-90), SYN]), [(0, 0, 16), (0, 0, 0)]);
}

fn drain_rounds(p: &mut InputPump, tab: &mut Fake) -> Vec<Vec<i32>> {
    let mut rounds = Vec::new();
    for _ in 0..1000 {
        let mut out = Vec::new();
        p.round(None::<&mut Fake>, Some(&mut *tab), &mut |s| out.push(s.buttons)).expect("round");
        if out.is_empty() && tab.0.is_empty() {
            return rounds;
        }
        rounds.push(out);
    }
    panic!("wheel carry never drained");
}

fn pulses(rounds: &[Vec<i32>]) -> Vec<i32> {
    rounds.iter().flatten().copied().filter(|&b| b & 24 != 0).collect()
}

#[test]
fn wheel_excess_detents_carry_across_bounded_rounds() {
    for frame in [[wheel(40), SYN], [hires(40 * 120), SYN]] {
        let mut p = InputPump::new();
        let rounds = drain_rounds(&mut p, &mut Fake(VecDeque::from(frame)));
        let sizes: Vec<usize> = rounds.iter().map(Vec::len).collect();
        assert_eq!(sizes, [32, 32, 16]);
        assert_eq!(pulses(&rounds), [8; 40]);
        assert!(rounds.iter().flatten().skip(1).step_by(2).all(|&b| b == 0));
    }
}

#[test]
fn wheel_carry_precedes_a_newer_opposite_frame_and_buttons() {
    let mut p = InputPump::new();
    let mut tab = Fake(VecDeque::from([wheel(20), SYN, key(0x110, 1), wheel(-3), SYN]));
    let rounds = drain_rounds(&mut p, &mut tab);
    assert_eq!(rounds.iter().map(|r| r.iter().filter(|&&b| b & 24 != 0).count()).max(), Some(16));
    let all: Vec<i32> = rounds.concat();
    let mut want: Vec<i32> = (0..20).flat_map(|_| [8, 0]).collect();
    want.push(1);
    want.extend((0..3).flat_map(|_| [17, 1]));
    assert_eq!(all, want);
}

#[test]
fn wheel_carry_clears_on_dropped_frame_and_reset() {
    let mut tablet = TabletState::default();
    assert_eq!(run_tablet(&mut tablet, &[wheel(40), SYN]).len() as i64, 2 * MAX_WHEEL_DETENTS);
    assert!(tablet.wheel_pending());
    let dropped = run_tablet(&mut tablet, &[InputEvent { typ: 0, code: 3, value: 0 }]);
    assert_eq!(dropped.len() as i64, 2 * MAX_WHEEL_DETENTS);
    assert!(!tablet.wheel_pending());
    assert!(run_tablet(&mut tablet, &[]).is_empty());
    run_tablet(&mut tablet, &[wheel(-40), SYN]);
    tablet.reset();
    assert!(!tablet.wheel_pending());
    assert!(run_tablet(&mut tablet, &[]).is_empty());
}

#[test]
fn wheel_extremes_saturate_the_carry_without_overflow() {
    for frame in [
        vec![wheel(i32::MIN), SYN],
        vec![wheel(i32::MIN), wheel(i32::MIN), SYN],
        vec![hires(i32::MIN), SYN],
    ] {
        let mut p = InputPump::new();
        let mut tab = Fake(VecDeque::from(frame));
        tab.0.push_back(key(0x110, 1));
        let rounds = drain_rounds(&mut p, &mut tab);
        assert!(rounds.iter().all(|r| r.len() as i64 <= 2 * MAX_WHEEL_DETENTS + 1));
        let down = pulses(&rounds);
        assert_eq!(down.len() as i64, MAX_WHEEL_CARRY);
        assert!(down.iter().all(|&b| b == 16));
        assert_eq!(rounds.concat().last(), Some(&1));
    }
    let mut p = InputPump::new();
    let mut tab = Fake(VecDeque::from([wheel(i32::MAX), wheel(i32::MAX), SYN]));
    let up = pulses(&drain_rounds(&mut p, &mut tab));
    assert_eq!(up.len() as i64, MAX_WHEEL_CARRY);
    assert!(up.iter().all(|&b| b == 8));
}

#[test]
fn legacy_qemu_trace_is_unchanged() {
    // Motion, click and release frames as QEMU's tablet sends them.
    let abs = |code, value| InputEvent { typ: 3, code, value };
    let mut tablet = TabletState::default();
    let trace = [
        abs(0, 16384),
        abs(1, 16384),
        SYN,
        abs(0, 32767),
        SYN,
        key(0x110, 1),
        SYN,
        abs(1, 0),
        SYN,
        key(0x110, 0),
        SYN,
        abs(0, 0),
        SYN,
    ];
    assert_eq!(run_tablet(&mut tablet, &trace), [(1023, 384, 1), (1023, 0, 0), (0, 0, 0)]);
    assert!(run_tablet(&mut tablet, &[]).is_empty());
}

struct Fake(VecDeque<InputEvent>);

impl InputSource for Fake {
    fn next_event(&mut self) -> crate::Result<Option<InputEvent>> {
        Ok(self.0.pop_front())
    }
}

fn pump(p: &mut InputPump, kbd: &mut Fake, tab: &mut Fake) -> Vec<MouseSample> {
    let mut out = Vec::new();
    p.round(Some(kbd), Some(tab), &mut |s| out.push(s)).expect("round");
    out
}

#[test]
fn pump_samples_modifiers_keyboard_first_per_round() {
    let mut p = InputPump::new();
    let mut kbd = Fake(VecDeque::from([key(29, 1)]));
    let mut tab = Fake(VecDeque::from([key(0x110, 1), SYN]));
    let down = pump(&mut p, &mut kbd, &mut tab);
    assert_eq!(down, [MouseSample { x: 0, y: 0, buttons: 1, mods: MOD_CTRL }]);
    kbd.0.push_back(key(29, 0));
    tab.0.extend([key(0x110, 0), SYN]);
    assert_eq!(pump(&mut p, &mut kbd, &mut tab)[0].mods, 0);
    // A whole Ctrl cycle queued before the click is sampled cannot be reordered.
    kbd.0.extend([key(29, 1), key(29, 0)]);
    tab.0.extend([key(0x110, 1), SYN]);
    assert_eq!(pump(&mut p, &mut kbd, &mut tab)[0].mods, 0);
}

#[test]
fn pump_bounds_each_round_and_keeps_runes_whole() {
    let mut p = InputPump::new();
    let mut kbd = Fake((0..100).map(|_| key(30, 1)).collect());
    let mut tab = Fake((0..100).map(|_| InputEvent { typ: 3, code: 0, value: 1 }).collect());
    assert_eq!(pump(&mut p, &mut kbd, &mut tab).len(), 1);
    assert_eq!((kbd.0.len(), tab.0.len()), (36, 36));
    let mut out = [0u8; 70];
    assert_eq!(p.pop_utf8(&mut out), 64);
    assert!(!p.runes_pending());
    for _ in 0..5 {
        let mut digits = Fake((0..64).map(|_| key(2, 1)).collect());
        p.round(Some(&mut digits), None::<&mut Fake>, &mut |_| {}).expect("round");
    }
    assert_eq!(p.dropped_runes, 64);
    assert_eq!(p.pop_utf8(&mut [0u8; 1024]), 256);
}

#[test]
fn pump_runs_with_only_a_tablet() {
    let mut p = InputPump::new();
    let mut tab = Fake(VecDeque::from([InputEvent { typ: 3, code: 1, value: 32767 }]));
    let mut out = Vec::new();
    p.set_screen(640, 480);
    p.round(None::<&mut Fake>, Some(&mut tab), &mut |s| out.push(s)).expect("round");
    assert_eq!(out, [MouseSample { x: 0, y: 479, buttons: 0, mods: 0 }]);
}

struct FakeCfg {
    regs: RefCell<[u8; 2]>,
    abs: bool,
    rel: bool,
    keys: bool,
}

impl CommonCfg for FakeCfg {
    fn read8(&self, off: usize) -> u8 {
        let [select, subsel] = *self.regs.borrow();
        let bits: &[u8] = match (select, subsel) {
            (0x11, 1) if self.keys => &[0xff; 5],
            (0x11, 1) => &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x07],
            (0x11, 2) if self.rel => &[0x00, 0x01],
            (0x11, 3) if self.abs => &[0x03],
            _ => &[],
        };
        match off {
            2 => bits.len() as u8,
            8.. => bits.get(off - 8).copied().unwrap_or(0),
            _ => 0,
        }
    }
    fn read16(&self, _: usize) -> u16 {
        0
    }
    fn read32(&self, _: usize) -> u32 {
        0
    }
    fn write8(&self, off: usize, v: u8) {
        self.regs.borrow_mut()[off] = v;
    }
    fn write16(&self, _: usize, _: u16) {}
    fn write32(&self, _: usize, _: u32) {}
}

#[test]
fn ev_bits_probe_classifies_keyboard_and_tablet() {
    let cfg = |abs, rel, keys| FakeCfg { regs: RefCell::new([0; 2]), abs, rel, keys };
    assert_eq!(input_role(&cfg(false, false, true)), InputRole::Keyboard);
    assert_eq!(input_role(&cfg(true, true, false)), InputRole::Pointer);
    assert_eq!(input_role(&cfg(false, true, false)), InputRole::Pointer);
    assert_eq!(input_role(&cfg(false, false, false)), InputRole::Unknown);
    let probed = cfg(true, false, false);
    input_role(&probed);
    assert_eq!(*probed.regs.borrow(), [0, 0]);
}
