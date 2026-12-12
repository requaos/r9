//! Touch, stylus and hardware-mouse to Plan 9 `/dev/mouse` chords.

#![forbid(unsafe_code)]

use crate::Point;

/// Plan 9 button 1 (select).
pub const P9_BTN_1: i32 = 1 << 0;
/// Plan 9 button 2 (execute/cut).
pub const P9_BTN_2: i32 = 1 << 1;
/// Plan 9 button 3 (look/paste).
pub const P9_BTN_3: i32 = 1 << 2;
/// Scroll up.
pub const P9_BTN_WHEEL_UP: i32 = 1 << 3;
/// Scroll down.
pub const P9_BTN_WHEEL_DOWN: i32 = 1 << 4;

/// The 49-byte `/dev/mouse` record length.
pub const PLAN9_MOUSE_PACKET_LEN: usize = 49;
/// The compact `RRI1` input frame length.
pub const RRI1_MOUSE_PACKET_LEN: usize = 20;
/// The `RRI1` magic.
pub const RRI1_MAGIC: [u8; 4] = *b"RRI1";
/// A mouse motion `RRI1` record.
pub const RRI1_KIND_MOUSE: u8 = 0x01;
/// A window resize `RRI1` record.
pub const RRI1_KIND_RESIZE: u8 = 0x03;

/// A parsed or emitted mouse state.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan9MouseRecord {
    /// Whether this is an `'r'` resize record.
    pub is_resize: bool,
    /// Position, or `(width, height)` for a resize.
    pub xy: Point,
    /// Button bitmask.
    pub buttons: i32,
    /// Milliseconds.
    pub msec: u32,
}

impl Plan9MouseRecord {
    /// A motion or button record.
    pub const fn motion(xy: Point, buttons: i32, msec: u32) -> Self {
        Self { is_resize: false, xy, buttons, msec }
    }

    /// A resize record.
    pub const fn resize(width: i32, height: i32, msec: u32) -> Self {
        Self { is_resize: true, xy: Point::new(width, height), buttons: 0, msec }
    }

    /// The exact 49-byte Plan 9 ASCII record.
    pub fn encode_49b(&self) -> [u8; PLAN9_MOUSE_PACKET_LEN] {
        let mut out = [b' '; PLAN9_MOUSE_PACKET_LEN];
        out[0] = if self.is_resize { b'r' } else { b'm' };
        write_i32_field_12(self.xy.x, &mut out[1..13]);
        write_i32_field_12(self.xy.y, &mut out[13..25]);
        write_i32_field_12(self.buttons, &mut out[25..37]);
        write_u32_field_12(self.msec, &mut out[37..49]);
        out
    }

    /// The compact 20-byte `RRI1` input frame.
    pub fn encode_rri1_20b(&self) -> [u8; RRI1_MOUSE_PACKET_LEN] {
        let mut out = [0u8; RRI1_MOUSE_PACKET_LEN];
        out[0..4].copy_from_slice(&RRI1_MAGIC);
        out[4] = if self.is_resize { RRI1_KIND_RESIZE } else { RRI1_KIND_MOUSE };
        out[5] = (self.buttons & 0xFF) as u8;
        out[8..12].copy_from_slice(&self.xy.x.to_le_bytes());
        out[12..16].copy_from_slice(&self.xy.y.to_le_bytes());
        out[16..20].copy_from_slice(&self.msec.to_le_bytes());
        out
    }
}

/// Up to four synthesized records from one input step.
#[derive(Copy, Clone, Debug)]
pub struct InlinePacketBatch {
    items: [Plan9MouseRecord; 4],
    len: usize,
    /// Whether the UI should tick haptics.
    pub haptic_tick: bool,
}

impl Default for InlinePacketBatch {
    fn default() -> Self {
        Self::empty()
    }
}

impl InlinePacketBatch {
    /// An empty batch.
    pub const fn empty() -> Self {
        Self {
            items: [Plan9MouseRecord {
                is_resize: false,
                xy: Point::new(0, 0),
                buttons: 0,
                msec: 0,
            }; 4],
            len: 0,
            haptic_tick: false,
        }
    }

    /// Append a record, dropping records past the fourth.
    pub fn push(&mut self, rec: Plan9MouseRecord) {
        if self.len < self.items.len() {
            self.items[self.len] = rec;
            self.len += 1;
        }
    }

    /// The records in the batch.
    pub fn as_slice(&self) -> &[Plan9MouseRecord] {
        &self.items[..self.len]
    }

    /// Whether the batch has no records.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// The pointer hardware class.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PointerTool {
    Finger,
    Stylus,
    Mouse,
}

/// A normalized pointer step.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TouchAction {
    Down { pointer_id: i32, xy: Point },
    PointerDown { pointer_id: i32, xy: Point, total_pointers: u8 },
    Move { primary_xy: Point, centroid_xy: Point, total_pointers: u8 },
    PointerUp { pointer_id: i32, xy: Point, remaining_pointers: u8 },
    Up { xy: Point },
    HoverOrScroll { xy: Point, vscroll_ticks: i32 },
    Cancel,
}

/// The accessory bar's armed modifier.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ArmedModifier {
    None,
    OneShot(i32),
    Locked(i32),
}

impl ArmedModifier {
    /// The button bit to use for the next touch.
    pub const fn active_button_bit(self) -> Option<i32> {
        match self {
            Self::None => None,
            Self::OneShot(b) | Self::Locked(b) => Some(b),
        }
    }
}

/// What the Compose accessory bar should show.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AccessoryUiState {
    pub active_wire_buttons: i32,
    pub armed: ArmedModifier,
    pub b1_hold_latched: bool,
}

/// DPI-scaled gesture thresholds.
#[derive(Copy, Clone, Debug)]
pub struct ChordTuning {
    pub tap_slop_px: i32,
    pub scroll_step_px: i32,
    pub multi_finger_landing_window_ms: u32,
    pub quick_tap_max_ms: u32,
    pub bar_double_tap_ms: u32,
}

impl ChordTuning {
    /// Scale the thresholds for an Android density.
    pub fn for_density_dpi(dpi: i32) -> Self {
        let scale = dpi.clamp(120, 640);
        Self {
            tap_slop_px: (14 * scale) / 160,
            scroll_step_px: ((16 * scale) / 160).max(8),
            multi_finger_landing_window_ms: 55,
            quick_tap_max_ms: 220,
            bar_double_tap_ms: 320,
        }
    }
}

impl Default for ChordTuning {
    fn default() -> Self {
        Self::for_density_dpi(160)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum GestureMode {
    Idle,
    PrimarySweep {
        primary_id: i32,
        primary_btn: i32,
        down_xy: Point,
        pinned_xy: Point,
        down_msec: u32,
        moved_beyond_slop: bool,
    },
    MultiFingerGesture {
        anchor_centroid: Point,
        last_centroid: Point,
        down_msec: u32,
        peak_pointers: u8,
        scrolling_active: bool,
        scroll_accum_y: i32,
    },
}

/// The stateful touch-to-3-button translator.
pub struct MobileChordMachine {
    tuning: ChordTuning,
    mode: GestureMode,
    armed: ArmedModifier,
    b1_hold_latched: bool,
    last_bar_tap: Option<(i32, u32)>,
    wire_buttons: i32,
    wire_xy: Point,
}

impl MobileChordMachine {
    /// A machine with `tuning`.
    pub fn new(tuning: ChordTuning) -> Self {
        Self {
            tuning,
            mode: GestureMode::Idle,
            armed: ArmedModifier::None,
            b1_hold_latched: false,
            last_bar_tap: None,
            wire_buttons: 0,
            wire_xy: Point::new(0, 0),
        }
    }

    /// Replace the density thresholds.
    pub fn set_density_dpi(&mut self, dpi: i32) {
        self.tuning = ChordTuning::for_density_dpi(dpi);
    }

    /// The accessory bar's snapshot.
    pub fn ui_state(&self) -> AccessoryUiState {
        AccessoryUiState {
            active_wire_buttons: self.wire_buttons,
            armed: self.armed,
            b1_hold_latched: self.b1_hold_latched,
        }
    }

    /// A resize record.
    pub fn on_surface_resized(&mut self, width: i32, height: i32, msec: u32) -> Plan9MouseRecord {
        Plan9MouseRecord::resize(width, height, msec)
    }

    /// A tap on `[B2]`/`[B3]` while `B1` is held emits a chord; otherwise it
    /// arms a one-shot or locked modifier.
    pub fn on_accessory_modifier_tap(&mut self, btn_bit: i32, msec: u32) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        let clean_bit = btn_bit & (P9_BTN_2 | P9_BTN_3);
        if clean_bit == 0 {
            return batch;
        }

        if (self.wire_buttons & P9_BTN_1) != 0 {
            let chord_mask = self.wire_buttons | clean_bit;
            let restore_mask = self.wire_buttons & !clean_bit;
            batch.push(Plan9MouseRecord::motion(self.wire_xy, chord_mask, msec));
            batch.push(Plan9MouseRecord::motion(self.wire_xy, restore_mask, msec.wrapping_add(1)));
            self.wire_buttons = restore_mask;
            batch.haptic_tick = true;
            return batch;
        }

        match self.armed {
            ArmedModifier::None => {
                self.armed = ArmedModifier::OneShot(clean_bit);
                self.last_bar_tap = Some((clean_bit, msec));
                batch.haptic_tick = true;
            }
            ArmedModifier::OneShot(cur) if cur == clean_bit => {
                if let Some((prev_bit, prev_ms)) = self.last_bar_tap
                    && prev_bit == clean_bit
                    && msec.saturating_sub(prev_ms) <= self.tuning.bar_double_tap_ms
                {
                    self.armed = ArmedModifier::Locked(clean_bit);
                    self.last_bar_tap = None;
                    batch.haptic_tick = true;
                    return batch;
                }
                self.armed = ArmedModifier::None;
                self.last_bar_tap = None;
            }
            ArmedModifier::Locked(cur) if cur == clean_bit => {
                self.armed = ArmedModifier::None;
                self.last_bar_tap = None;
            }
            ArmedModifier::OneShot(_) | ArmedModifier::Locked(_) => {
                self.armed = ArmedModifier::OneShot(clean_bit);
                self.last_bar_tap = Some((clean_bit, msec));
                batch.haptic_tick = true;
            }
        }

        batch
    }

    /// Toggle `[B1]` latch.
    pub fn on_toggle_b1_latch(&mut self, msec: u32) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        self.b1_hold_latched = !self.b1_hold_latched;
        batch.haptic_tick = true;

        if !self.b1_hold_latched && matches!(self.mode, GestureMode::Idle) && self.wire_buttons != 0
        {
            self.wire_buttons = 0;
            batch.push(Plan9MouseRecord::motion(self.wire_xy, 0, msec));
        }
        batch
    }

    /// Feed one pointer step.
    pub fn on_pointer_event(
        &mut self,
        tool: PointerTool,
        action: TouchAction,
        hw_buttons_mask: i32,
        msec: u32,
    ) -> InlinePacketBatch {
        match tool {
            PointerTool::Mouse => self.handle_hardware_mouse(action, hw_buttons_mask, msec),
            PointerTool::Stylus => self.handle_stylus(action, hw_buttons_mask, msec),
            PointerTool::Finger => self.handle_finger_touch(action, msec),
        }
    }

    fn handle_hardware_mouse(
        &mut self,
        action: TouchAction,
        hw_buttons: i32,
        msec: u32,
    ) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        let mapped_btns = hw_buttons & (P9_BTN_1 | P9_BTN_2 | P9_BTN_3);

        match action {
            TouchAction::Down { xy, .. }
            | TouchAction::Move { primary_xy: xy, .. }
            | TouchAction::Up { xy } => {
                let effective = if matches!(action, TouchAction::Up { .. }) {
                    mapped_btns
                } else if let Some(armed_bit) = self.armed.active_button_bit() {
                    if mapped_btns == P9_BTN_1 { armed_bit } else { mapped_btns }
                } else {
                    mapped_btns
                };
                if matches!(action, TouchAction::Up { .. })
                    && effective == 0
                    && matches!(self.armed, ArmedModifier::OneShot(_))
                {
                    self.armed = ArmedModifier::None;
                }
                self.emit_if_changed(&mut batch, xy, effective, msec);
            }
            TouchAction::HoverOrScroll { xy, vscroll_ticks } => {
                if vscroll_ticks != 0 {
                    let wheel_bit =
                        if vscroll_ticks > 0 { P9_BTN_WHEEL_UP } else { P9_BTN_WHEEL_DOWN };
                    for _ in 0..vscroll_ticks.unsigned_abs().min(2) {
                        batch.push(Plan9MouseRecord::motion(
                            xy,
                            self.wire_buttons | wheel_bit,
                            msec,
                        ));
                        batch.push(Plan9MouseRecord::motion(xy, self.wire_buttons, msec));
                    }
                    self.wire_xy = xy;
                } else {
                    self.emit_if_changed(&mut batch, xy, mapped_btns, msec);
                }
            }
            TouchAction::Cancel => self.reset_and_release(&mut batch, msec),
            _ => {}
        }
        batch
    }

    fn handle_stylus(
        &mut self,
        action: TouchAction,
        hw_buttons: i32,
        msec: u32,
    ) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        let barrel_b2 = (hw_buttons & P9_BTN_2) != 0;
        let barrel_b3 = (hw_buttons & P9_BTN_3) != 0;

        match action {
            TouchAction::Down { pointer_id, xy } => {
                let primary_btn = if barrel_b3 {
                    P9_BTN_3
                } else if barrel_b2 {
                    P9_BTN_2
                } else {
                    self.armed.active_button_bit().unwrap_or(P9_BTN_1)
                };
                self.mode = GestureMode::PrimarySweep {
                    primary_id: pointer_id,
                    primary_btn,
                    down_xy: xy,
                    pinned_xy: xy,
                    down_msec: msec,
                    moved_beyond_slop: false,
                };
                self.emit_if_changed(&mut batch, xy, primary_btn, msec);
            }
            TouchAction::Move { primary_xy, .. } => {
                if let GestureMode::PrimarySweep { primary_btn, pinned_xy, .. } = &mut self.mode {
                    *pinned_xy = primary_xy;
                    let mut mask = *primary_btn;
                    if *primary_btn == P9_BTN_1 {
                        if barrel_b2 {
                            mask |= P9_BTN_2;
                        }
                        if barrel_b3 {
                            mask |= P9_BTN_3;
                        }
                    }
                    self.emit_if_changed(&mut batch, primary_xy, mask, msec);
                }
            }
            TouchAction::Up { xy } => self.finish_primary_sweep(&mut batch, xy, msec),
            TouchAction::HoverOrScroll { xy, .. } => {
                if self.wire_buttons == 0 {
                    self.emit_if_changed(&mut batch, xy, 0, msec);
                }
            }
            TouchAction::Cancel => self.reset_and_release(&mut batch, msec),
            _ => {}
        }
        batch
    }

    fn handle_finger_touch(&mut self, action: TouchAction, msec: u32) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();

        match action {
            TouchAction::Down { pointer_id, xy } => {
                if self.b1_hold_latched && (self.wire_buttons & P9_BTN_1) != 0 {
                    self.b1_hold_latched = false;
                    self.emit_if_changed(&mut batch, self.wire_xy, 0, msec);
                }
                let primary_btn = self.armed.active_button_bit().unwrap_or(P9_BTN_1);
                self.mode = GestureMode::PrimarySweep {
                    primary_id: pointer_id,
                    primary_btn,
                    down_xy: xy,
                    pinned_xy: xy,
                    down_msec: msec,
                    moved_beyond_slop: false,
                };
                self.emit_if_changed(&mut batch, xy, primary_btn, msec);
            }
            TouchAction::PointerDown { xy: second_xy, total_pointers, .. } => match self.mode {
                GestureMode::PrimarySweep {
                    primary_btn,
                    down_xy,
                    pinned_xy,
                    down_msec,
                    moved_beyond_slop,
                    ..
                } => {
                    let dt = msec.saturating_sub(down_msec);
                    if !moved_beyond_slop && dt <= self.tuning.multi_finger_landing_window_ms {
                        let mid = Point::new(
                            (down_xy.x + second_xy.x) / 2,
                            (down_xy.y + second_xy.y) / 2,
                        );
                        self.emit_if_changed(&mut batch, down_xy, 0, msec);
                        self.mode = GestureMode::MultiFingerGesture {
                            anchor_centroid: mid,
                            last_centroid: mid,
                            down_msec,
                            peak_pointers: total_pointers.max(2),
                            scrolling_active: false,
                            scroll_accum_y: 0,
                        };
                    } else if primary_btn == P9_BTN_1 {
                        let chord_bit = if second_xy.x < pinned_xy.x { P9_BTN_2 } else { P9_BTN_3 };
                        batch.push(Plan9MouseRecord::motion(pinned_xy, P9_BTN_1 | chord_bit, msec));
                        batch.push(Plan9MouseRecord::motion(
                            pinned_xy,
                            P9_BTN_1,
                            msec.wrapping_add(1),
                        ));
                        self.wire_buttons = P9_BTN_1;
                        self.wire_xy = pinned_xy;
                        batch.haptic_tick = true;
                    }
                }
                GestureMode::MultiFingerGesture {
                    anchor_centroid,
                    last_centroid,
                    down_msec,
                    peak_pointers,
                    scrolling_active,
                    scroll_accum_y,
                } => {
                    self.mode = GestureMode::MultiFingerGesture {
                        anchor_centroid,
                        last_centroid,
                        down_msec,
                        peak_pointers: peak_pointers.max(total_pointers),
                        scrolling_active,
                        scroll_accum_y,
                    };
                }
                GestureMode::Idle => {}
            },
            TouchAction::Move { primary_xy, centroid_xy, total_pointers } => match &mut self.mode {
                GestureMode::PrimarySweep {
                    primary_btn,
                    down_xy,
                    pinned_xy,
                    moved_beyond_slop,
                    ..
                } => {
                    if total_pointers <= 1 {
                        if !*moved_beyond_slop
                            && exceeds_slop(primary_xy, *down_xy, self.tuning.tap_slop_px)
                        {
                            *moved_beyond_slop = true;
                        }
                        *pinned_xy = primary_xy;
                        let buttons = *primary_btn;
                        self.emit_if_changed(&mut batch, primary_xy, buttons, msec);
                    }
                }
                GestureMode::MultiFingerGesture {
                    anchor_centroid,
                    last_centroid,
                    scrolling_active,
                    scroll_accum_y,
                    ..
                } => {
                    if !*scrolling_active
                        && exceeds_slop(centroid_xy, *anchor_centroid, self.tuning.tap_slop_px)
                    {
                        *scrolling_active = true;
                    }
                    if *scrolling_active {
                        let dy = centroid_xy.y - last_centroid.y;
                        *scroll_accum_y += dy;
                        *last_centroid = centroid_xy;
                        let step = self.tuning.scroll_step_px;
                        let mut emitted = 0usize;
                        while scroll_accum_y.abs() >= step && emitted < 2 {
                            let wheel_bit = if *scroll_accum_y > 0 {
                                *scroll_accum_y -= step;
                                P9_BTN_WHEEL_UP
                            } else {
                                *scroll_accum_y += step;
                                P9_BTN_WHEEL_DOWN
                            };
                            batch.push(Plan9MouseRecord::motion(*anchor_centroid, wheel_bit, msec));
                            batch.push(Plan9MouseRecord::motion(*anchor_centroid, 0, msec));
                            emitted += 1;
                        }
                        self.wire_xy = *anchor_centroid;
                    }
                }
                GestureMode::Idle => {}
            },
            TouchAction::PointerUp { .. } => {}
            TouchAction::Up { xy } => match self.mode {
                GestureMode::PrimarySweep { pinned_xy, .. } => {
                    let final_xy = if exceeds_slop(xy, pinned_xy, self.tuning.tap_slop_px * 4) {
                        pinned_xy
                    } else {
                        xy
                    };
                    self.finish_primary_sweep(&mut batch, final_xy, msec);
                }
                GestureMode::MultiFingerGesture {
                    anchor_centroid,
                    down_msec,
                    peak_pointers,
                    scrolling_active,
                    ..
                } => {
                    if !scrolling_active
                        && msec.saturating_sub(down_msec) <= self.tuning.quick_tap_max_ms
                    {
                        let tap_btn = if peak_pointers >= 3 { P9_BTN_2 } else { P9_BTN_3 };
                        batch.push(Plan9MouseRecord::motion(anchor_centroid, tap_btn, msec));
                        batch.push(Plan9MouseRecord::motion(
                            anchor_centroid,
                            0,
                            msec.wrapping_add(10),
                        ));
                        self.wire_xy = anchor_centroid;
                        self.wire_buttons = 0;
                        batch.haptic_tick = true;
                    }
                    self.mode = GestureMode::Idle;
                }
                GestureMode::Idle => {}
            },
            TouchAction::HoverOrScroll { .. } => {}
            TouchAction::Cancel => self.reset_and_release(&mut batch, msec),
        }

        batch
    }

    fn finish_primary_sweep(&mut self, batch: &mut InlinePacketBatch, xy: Point, msec: u32) {
        let keep_b1 = self.b1_hold_latched && (self.wire_buttons & P9_BTN_1) != 0;
        self.mode = GestureMode::Idle;
        if matches!(self.armed, ArmedModifier::OneShot(_)) {
            self.armed = ArmedModifier::None;
        }
        self.emit_if_changed(batch, xy, if keep_b1 { P9_BTN_1 } else { 0 }, msec);
    }

    fn reset_and_release(&mut self, batch: &mut InlinePacketBatch, msec: u32) {
        self.mode = GestureMode::Idle;
        self.b1_hold_latched = false;
        if matches!(self.armed, ArmedModifier::OneShot(_)) {
            self.armed = ArmedModifier::None;
        }
        if self.wire_buttons != 0 {
            self.wire_buttons = 0;
            batch.push(Plan9MouseRecord::motion(self.wire_xy, 0, msec));
        }
    }

    #[inline]
    fn emit_if_changed(
        &mut self,
        batch: &mut InlinePacketBatch,
        xy: Point,
        buttons: i32,
        msec: u32,
    ) {
        if xy != self.wire_xy || buttons != self.wire_buttons {
            self.wire_xy = xy;
            self.wire_buttons = buttons;
            batch.push(Plan9MouseRecord::motion(xy, buttons, msec));
        }
    }
}

#[inline]
fn exceeds_slop(a: Point, b: Point, slop: i32) -> bool {
    (a.x - b.x).abs() > slop || (a.y - b.y).abs() > slop
}

fn write_i32_field_12(val: i32, field: &mut [u8]) {
    field.fill(b' ');
    let neg = val < 0;
    let mut mag = i64::from(val).unsigned_abs();
    let mut pos = 11usize;
    if mag == 0 {
        pos -= 1;
        field[pos] = b'0';
    } else {
        while mag > 0 && pos > 1 {
            pos -= 1;
            field[pos] = b'0' + (mag % 10) as u8;
            mag /= 10;
        }
    }
    if neg && pos > 0 {
        pos -= 1;
        field[pos] = b'-';
    }
}

fn write_u32_field_12(mut val: u32, field: &mut [u8]) {
    field.fill(b' ');
    let mut pos = 11usize;
    if val == 0 {
        pos -= 1;
        field[pos] = b'0';
    } else {
        while val > 0 && pos > 0 {
            pos -= 1;
            field[pos] = b'0' + (val % 10) as u8;
            val /= 10;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: i32, y: i32) -> Point {
        Point::new(x, y)
    }

    #[test]
    fn mouse_record_is_the_exact_49_byte_layout() {
        let rec = Plan9MouseRecord::motion(point(640, -12), P9_BTN_1 | P9_BTN_2, 1234);
        let bytes = rec.encode_49b();
        assert_eq!(bytes.len(), 49);
        assert_eq!(&bytes[..13], b"m        640 ");
        assert_eq!(&bytes[13..25], b"        -12 ");
        assert_eq!(&bytes[25..37], b"          3 ");
        assert_eq!(&bytes[37..49], b"       1234 ");
        let resize = Plan9MouseRecord::resize(1080, 1920, 7).encode_49b();
        assert_eq!(resize[0], b'r');
        assert_eq!(&resize[1..13], b"       1080 ");
    }

    #[test]
    fn a_single_finger_tap_is_b1_down_then_up() {
        let mut m = MobileChordMachine::new(ChordTuning::default());
        let down = m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::Down { pointer_id: 0, xy: point(10, 20) },
            0,
            0,
        );
        assert_eq!(down.as_slice(), &[Plan9MouseRecord::motion(point(10, 20), 1, 0)]);
        let up =
            m.on_pointer_event(PointerTool::Finger, TouchAction::Up { xy: point(10, 20) }, 0, 50);
        assert_eq!(up.as_slice(), &[Plan9MouseRecord::motion(point(10, 20), 0, 50)]);
    }

    #[test]
    fn two_and_three_finger_quick_taps_are_b3_and_b2() {
        for (fingers, expected) in [(2u8, P9_BTN_3), (3u8, P9_BTN_2)] {
            let mut m = MobileChordMachine::new(ChordTuning::default());
            m.on_pointer_event(
                PointerTool::Finger,
                TouchAction::Down { pointer_id: 0, xy: point(100, 100) },
                0,
                0,
            );
            m.on_pointer_event(
                PointerTool::Finger,
                TouchAction::PointerDown { pointer_id: 1, xy: point(120, 100), total_pointers: 2 },
                0,
                10,
            );
            if fingers == 3 {
                m.on_pointer_event(
                    PointerTool::Finger,
                    TouchAction::PointerDown {
                        pointer_id: 2,
                        xy: point(110, 120),
                        total_pointers: 3,
                    },
                    0,
                    12,
                );
            }
            let up = m.on_pointer_event(
                PointerTool::Finger,
                TouchAction::Up { xy: point(110, 100) },
                0,
                100,
            );
            let expected_rec = Plan9MouseRecord::motion(point(110, 100), expected, 100);
            assert_eq!(up.as_slice()[0], expected_rec, "fingers={fingers}");
        }
    }

    #[test]
    fn second_finger_during_a_selection_emits_cut_or_paste() {
        let mut m = MobileChordMachine::new(ChordTuning::default());
        m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::Down { pointer_id: 0, xy: point(100, 100) },
            0,
            0,
        );
        m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::Move {
                primary_xy: point(100, 140),
                centroid_xy: point(100, 140),
                total_pointers: 1,
            },
            0,
            200,
        );
        let cut = m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::PointerDown { pointer_id: 1, xy: point(80, 140), total_pointers: 2 },
            0,
            300,
        );
        assert_eq!(cut.as_slice()[0], Plan9MouseRecord::motion(point(100, 140), 3, 300));
        assert_eq!(cut.as_slice()[1], Plan9MouseRecord::motion(point(100, 140), 1, 301));

        let paste = m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::PointerDown { pointer_id: 2, xy: point(130, 140), total_pointers: 3 },
            0,
            320,
        );
        assert_eq!(paste.as_slice()[0], Plan9MouseRecord::motion(point(100, 140), 5, 320));
    }

    #[test]
    fn accessory_bar_chords_and_latches() {
        let mut m = MobileChordMachine::new(ChordTuning::default());
        m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::Down { pointer_id: 0, xy: point(10, 10) },
            0,
            0,
        );
        let cut = m.on_accessory_modifier_tap(P9_BTN_2, 20);
        assert_eq!(cut.as_slice()[0], Plan9MouseRecord::motion(point(10, 10), 3, 20));
        assert_eq!(cut.as_slice()[1], Plan9MouseRecord::motion(point(10, 10), 1, 21));

        let latch = m.on_toggle_b1_latch(30);
        assert!(latch.haptic_tick);
        assert!(m.ui_state().b1_hold_latched);
        let up =
            m.on_pointer_event(PointerTool::Finger, TouchAction::Up { xy: point(15, 10) }, 0, 40);
        assert_eq!(up.as_slice()[0], Plan9MouseRecord::motion(point(15, 10), 1, 40));

        let release = m.on_toggle_b1_latch(350);
        assert_eq!(release.as_slice()[0].buttons, 0);
        let one_shot = m.on_accessory_modifier_tap(P9_BTN_3, 400);
        assert!(one_shot.is_empty());
        assert_eq!(m.ui_state().armed, ArmedModifier::OneShot(P9_BTN_3));
        m.on_accessory_modifier_tap(P9_BTN_3, 500);
        assert_eq!(m.ui_state().armed, ArmedModifier::Locked(P9_BTN_3));
    }

    #[test]
    fn two_finger_drag_scrolls_and_cancel_releases() {
        let mut m = MobileChordMachine::new(ChordTuning::default());
        m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::Down { pointer_id: 0, xy: point(100, 100) },
            0,
            0,
        );
        m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::PointerDown { pointer_id: 1, xy: point(120, 100), total_pointers: 2 },
            0,
            10,
        );
        let scroll = m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::Move {
                primary_xy: point(100, 80),
                centroid_xy: point(110, 80),
                total_pointers: 2,
            },
            0,
            20,
        );
        assert!(scroll.as_slice().iter().any(|r| (r.buttons & P9_BTN_WHEEL_DOWN) != 0));

        m.on_pointer_event(
            PointerTool::Finger,
            TouchAction::Down { pointer_id: 0, xy: point(50, 50) },
            0,
            100,
        );
        let cancel = m.on_pointer_event(PointerTool::Finger, TouchAction::Cancel, 0, 110);
        assert_eq!(cancel.as_slice().last().unwrap().buttons, 0);
    }
}
