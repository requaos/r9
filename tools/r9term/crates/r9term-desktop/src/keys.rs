//! Desktop key and pointer translation into Plan 9 input.

use r9term_draw::Point;
use r9term_draw::chord::{
    InlinePacketBatch, P9_BTN_1, P9_BTN_2, P9_BTN_3, P9_BTN_WHEEL_DOWN, P9_BTN_WHEEL_UP,
    Plan9MouseRecord,
};

/// The modifier state winit reports.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Modifiers {
    /// Shift.
    pub shift: bool,
    /// Control.
    pub ctrl: bool,
    /// Option / Alt.
    pub alt: bool,
    /// Command / Super.
    pub logo: bool,
}

/// A keyboard key with its text already resolved by the platform.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum KeyCode {
    /// A printable or composed character.
    Char(char),
    /// Return.
    Enter,
    /// Tab.
    Tab,
    /// Escape.
    Escape,
    /// Backspace.
    Backspace,
    /// Forward delete.
    Delete,
    /// Insert.
    Insert,
    /// An arrow key.
    Arrow(u8),
    /// Home, End, PageUp, PageDown, or a function key.
    Named(u16),
}

/// Translate one key into the rune written to `/dev/cons` and `/dev/kbd`.
///
/// Plan 9's erase rune is `DEL` (0x7f), so Backspace and Forward Delete both
/// produce it.  Command shortcuts are left to the window layer.
pub fn translate_key(text: Option<&str>, code: KeyCode, modifiers: Modifiers) -> Option<char> {
    if modifiers.logo {
        return None;
    }
    if modifiers.ctrl
        && let KeyCode::Char(value) = code
        && let Some(control) = control_rune(value)
    {
        return Some(control);
    }
    match code {
        KeyCode::Enter => return Some('\n'),
        KeyCode::Tab => return Some('\t'),
        KeyCode::Escape => return Some('\u{1b}'),
        KeyCode::Backspace | KeyCode::Delete => return Some('\u{7f}'),
        KeyCode::Char(_) | KeyCode::Insert | KeyCode::Arrow(_) | KeyCode::Named(_) => {}
    }
    if let Some(text) = text
        && let Some(first) = text.chars().next()
    {
        return Some(if first == '\r' { '\n' } else { first });
    }
    match code {
        KeyCode::Char(value) => Some(value),
        _ => None,
    }
}

/// The C0 rune for `Ctrl` plus `value`.
pub fn control_rune(value: char) -> Option<char> {
    let value = value.to_ascii_lowercase();
    let code = match value {
        'a'..='z' => value as u32 - 'a' as u32 + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 27,
        '\\' | '4' => 28,
        ']' | '5' => 29,
        '^' | '6' => 30,
        '_' | '7' | '/' => 31,
        '?' | '8' => 127,
        _ => return None,
    };
    char::from_u32(code)
}

/// A physical mouse button.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PointerButton {
    /// Primary.
    Left,
    /// Middle.
    Middle,
    /// Secondary.
    Right,
}

impl PointerButton {
    /// The stable slot index.
    pub const fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
}

/// The modifiers that select the macOS chord fallback.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct MouseModifiers {
    /// Option.
    pub option: bool,
    /// Command.
    pub command: bool,
}

/// Map a physical button plus modifiers to Plan 9 button bits.
///
/// A plain left click is `B1`.  Option+left is the missing middle button
/// (`B2`), Command+left is the right button (`B3`), and both together emit the
/// `B2|B3` chord.  Physical middle and right buttons always work directly.
pub const fn chord_for(button: PointerButton, modifiers: MouseModifiers) -> i32 {
    match (button, modifiers.option, modifiers.command) {
        (PointerButton::Left, false, false) => P9_BTN_1,
        (PointerButton::Left, true, false) => P9_BTN_2,
        (PointerButton::Left, false, true) => P9_BTN_3,
        (PointerButton::Left, true, true) => P9_BTN_2 | P9_BTN_3,
        (PointerButton::Middle, _, _) => P9_BTN_2,
        (PointerButton::Right, _, _) => P9_BTN_3,
    }
}

/// The latched pointer state for one window.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PointerState {
    x: i32,
    y: i32,
    buttons: i32,
    assigned: [i32; 3],
}

impl Default for PointerState {
    fn default() -> Self {
        Self::new(0, 0)
    }
}

impl PointerState {
    /// A pointer at `(x, y)` with no buttons down.
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y, buttons: 0, assigned: [0; 3] }
    }

    /// The current position.
    pub const fn position(&self) -> Point {
        Point::new(self.x, self.y)
    }

    /// The current Plan 9 button mask.
    pub const fn buttons(&self) -> i32 {
        self.buttons
    }

    /// Move and return one motion record.
    pub fn move_to(&mut self, x: i32, y: i32, msec: u32) -> Plan9MouseRecord {
        self.x = x.max(0);
        self.y = y.max(0);
        Plan9MouseRecord::motion(self.position(), self.buttons, msec)
    }

    /// Press a button and return the button edge.
    pub fn press(
        &mut self,
        button: PointerButton,
        modifiers: MouseModifiers,
        msec: u32,
    ) -> Plan9MouseRecord {
        let bit = chord_for(button, modifiers);
        self.assigned[button.index()] = bit;
        self.buttons |= bit;
        Plan9MouseRecord::motion(self.position(), self.buttons, msec)
    }

    /// Release a button and return the button edge.
    pub fn release(&mut self, button: PointerButton, msec: u32) -> Plan9MouseRecord {
        let bit = self.assigned[button.index()];
        self.assigned[button.index()] = 0;
        self.buttons &= !bit;
        Plan9MouseRecord::motion(self.position(), self.buttons, msec)
    }

    /// Build the press/release pair for each wheel tick.
    pub fn scroll(&mut self, ticks: i32, msec: u32) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        if ticks == 0 {
            return batch;
        }
        let bit = if ticks > 0 { P9_BTN_WHEEL_UP } else { P9_BTN_WHEEL_DOWN };
        let base = self.buttons & !(P9_BTN_WHEEL_UP | P9_BTN_WHEEL_DOWN);
        for _ in 0..ticks.abs().min(2) {
            batch.push(Plan9MouseRecord::motion(self.position(), base | bit, msec));
            batch.push(Plan9MouseRecord::motion(self.position(), base, msec));
        }
        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_text_and_control_runes_translate() {
        let none = Modifiers::default();
        assert_eq!(translate_key(Some("a"), KeyCode::Char('a'), none), Some('a'));
        assert_eq!(translate_key(Some("é"), KeyCode::Char('é'), none), Some('é'));
        assert_eq!(translate_key(None, KeyCode::Char('x'), none), Some('x'));

        let ctrl = Modifiers { ctrl: true, ..Modifiers::default() };
        assert_eq!(translate_key(Some("c"), KeyCode::Char('c'), ctrl), Some('\u{3}'));
        assert_eq!(translate_key(None, KeyCode::Char('Z'), ctrl), Some('\u{1a}'));
        assert_eq!(translate_key(None, KeyCode::Char('['), ctrl), Some('\u{1b}'));
        assert_eq!(translate_key(None, KeyCode::Char(' '), ctrl), Some('\0'));
        assert_eq!(translate_key(None, KeyCode::Char('?'), ctrl), Some('\u{7f}'));
    }

    #[test]
    fn named_keys_are_plan9_runes() {
        let none = Modifiers::default();
        assert_eq!(translate_key(None, KeyCode::Enter, none), Some('\n'));
        assert_eq!(translate_key(Some("\r"), KeyCode::Enter, none), Some('\n'));
        assert_eq!(translate_key(None, KeyCode::Tab, none), Some('\t'));
        assert_eq!(translate_key(None, KeyCode::Escape, none), Some('\u{1b}'));
        assert_eq!(translate_key(None, KeyCode::Backspace, none), Some('\u{7f}'));
        assert_eq!(translate_key(None, KeyCode::Delete, none), Some('\u{7f}'));
        assert_eq!(translate_key(None, KeyCode::Arrow(0), none), None);
    }

    #[test]
    fn command_shortcuts_are_left_to_the_window() {
        let command = Modifiers { logo: true, ..Modifiers::default() };
        assert_eq!(translate_key(Some("v"), KeyCode::Char('v'), command), None);
        let option = Modifiers { alt: true, ..Modifiers::default() };
        assert_eq!(translate_key(Some("é"), KeyCode::Char('e'), option), Some('é'));
    }

    #[test]
    fn option_and_command_make_the_three_button_mouse() {
        let plain = MouseModifiers::default();
        let option = MouseModifiers { option: true, ..MouseModifiers::default() };
        let command = MouseModifiers { command: true, ..MouseModifiers::default() };
        let both = MouseModifiers { option: true, command: true };
        assert_eq!(chord_for(PointerButton::Left, plain), P9_BTN_1);
        assert_eq!(chord_for(PointerButton::Left, option), P9_BTN_2);
        assert_eq!(chord_for(PointerButton::Left, command), P9_BTN_3);
        assert_eq!(chord_for(PointerButton::Left, both), P9_BTN_2 | P9_BTN_3);
        assert_eq!(chord_for(PointerButton::Middle, plain), P9_BTN_2);
        assert_eq!(chord_for(PointerButton::Right, plain), P9_BTN_3);
    }

    #[test]
    fn pointer_edges_latch_and_release_the_mapped_chord() {
        let mut pointer = PointerState::new(10, 20);
        let command = MouseModifiers { command: true, ..MouseModifiers::default() };
        let pressed = pointer.press(PointerButton::Left, command, 5);
        assert_eq!(pressed.buttons, P9_BTN_3);
        assert_eq!(pressed.xy, Point::new(10, 20));
        assert_eq!(pointer.buttons(), P9_BTN_3);
        let released = pointer.release(PointerButton::Left, 6);
        assert_eq!(released.buttons, 0);
        assert_eq!(pointer.buttons(), 0);

        pointer.press(PointerButton::Left, MouseModifiers::default(), 7);
        pointer.press(PointerButton::Right, MouseModifiers::default(), 8);
        assert_eq!(pointer.buttons(), P9_BTN_1 | P9_BTN_3);
        pointer.release(PointerButton::Left, 9);
        assert_eq!(pointer.buttons(), P9_BTN_3);
        pointer.release(PointerButton::Right, 10);
        assert_eq!(pointer.buttons(), 0);
    }

    #[test]
    fn wheel_ticks_emit_press_then_release() {
        let mut pointer = PointerState::new(3, 4);
        pointer.press(PointerButton::Left, MouseModifiers::default(), 0);
        let batch = pointer.scroll(-2, 10);
        let records = batch.as_slice();
        assert_eq!(records.len(), 4);
        assert_eq!(records[0].buttons, P9_BTN_1 | P9_BTN_WHEEL_DOWN);
        assert_eq!(records[1].buttons, P9_BTN_1);
        assert_eq!(records[3].buttons, P9_BTN_1);
        assert!(pointer.scroll(0, 0).is_empty());
    }

    #[test]
    fn pointer_motion_never_goes_negative() {
        let mut pointer = PointerState::new(1, 2);
        assert_eq!(pointer.move_to(-5, -7, 0).xy, Point::new(0, 0));
    }
}
