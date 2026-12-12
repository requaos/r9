//! Plan 9 `/dev/cons` rune to Linux evdev translation.
//!
//! Plan 9 delivers keys as UTF-8 runes, including control bytes and Private
//! Use Area navigation codes from `keyboard(2)`. Wayland delivers evdev key
//! codes plus modifier state, so the bridge translates each rune into one
//! stroke and synthesises Shift/Ctrl around it when the rune requires them.

/// Linux evdev key codes used by the bridge.
pub mod code {
    /// Escape.
    pub const ESC: u32 = 1;
    /// Digit 1.
    pub const KEY_1: u32 = 2;
    /// Digit 0.
    pub const KEY_0: u32 = 11;
    /// Backspace.
    pub const BACKSPACE: u32 = 14;
    /// Tab.
    pub const TAB: u32 = 15;
    /// Enter.
    pub const ENTER: u32 = 28;
    /// Left Control.
    pub const LEFTCTRL: u32 = 29;
    /// Left Shift.
    pub const LEFTSHIFT: u32 = 42;
    /// Space.
    pub const SPACE: u32 = 57;
    /// F1.
    pub const F1: u32 = 59;
    /// Home.
    pub const HOME: u32 = 102;
    /// Up arrow.
    pub const UP: u32 = 103;
    /// Page Up.
    pub const PAGEUP: u32 = 104;
    /// Left arrow.
    pub const LEFT: u32 = 105;
    /// Right arrow.
    pub const RIGHT: u32 = 106;
    /// End.
    pub const END: u32 = 107;
    /// Down arrow.
    pub const DOWN: u32 = 108;
    /// Page Down.
    pub const PAGEDOWN: u32 = 109;
    /// Insert.
    pub const INSERT: u32 = 110;
    /// Delete.
    pub const DELETE: u32 = 111;
}

/// Modifier bits in the Linux `xkb` convention used by `wl_keyboard`.
pub mod modifier {
    /// Shift.
    pub const SHIFT: u32 = 1;
    /// Control.
    pub const CONTROL: u32 = 4;
}

/// One translated keystroke.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EvdevStroke {
    /// Linux evdev key code.
    pub code: u32,
    /// Whether Shift must be held while the key is pressed.
    pub shift: bool,
    /// Whether Control must be held while the key is pressed.
    pub ctrl: bool,
}

impl EvdevStroke {
    /// Modifier mask implied by this stroke.
    #[must_use]
    pub const fn modifiers(self) -> u32 {
        (if self.shift { modifier::SHIFT } else { 0 })
            | (if self.ctrl { modifier::CONTROL } else { 0 })
    }
}

/// Translate one Plan 9 rune to an evdev stroke.
///
/// Unknown Unicode punctuation falls back to Space, matching the host VMM
/// keymap contract; printable ASCII, control chords, and Plan 9 PUA navigation
/// keys are translated exactly.
#[must_use]
pub fn plan9_rune_to_evdev(rune: char) -> EvdevStroke {
    let stroke = |code, shift, ctrl| EvdevStroke { code, shift, ctrl };
    match rune {
        '\x1b' => stroke(code::ESC, false, false),
        '\x08' => stroke(code::BACKSPACE, false, false),
        '\t' => stroke(code::TAB, false, false),
        '\n' | '\r' => stroke(code::ENTER, false, false),
        ' ' => stroke(code::SPACE, false, false),
        '\x7f' => stroke(code::DELETE, false, false),
        '\u{F001}'..='\u{F00A}' => stroke(code::F1 + (rune as u32 - 0xF001), false, false),
        '\u{F00D}' => stroke(code::HOME, false, false),
        '\u{F00E}' => stroke(code::UP, false, false),
        '\u{F00F}' => stroke(code::PAGEUP, false, false),
        '\u{F011}' => stroke(code::LEFT, false, false),
        '\u{F012}' => stroke(code::RIGHT, false, false),
        '\u{F013}' => stroke(code::PAGEDOWN, false, false),
        '\u{F014}' => stroke(code::INSERT, false, false),
        '\u{F018}' => stroke(code::END, false, false),
        '\u{F080}' | '\u{F800}' => stroke(code::DOWN, false, false),
        c @ '\x01'..='\x1a' => {
            let letter = (c as u8 - 1 + b'a') as char;
            stroke(letter_scancode(letter), false, true)
        }
        '1'..='9' => stroke(code::KEY_1 + (rune as u32 - '1' as u32), false, false),
        '0' => stroke(code::KEY_0, false, false),
        'a'..='z' => stroke(letter_scancode(rune), false, false),
        'A'..='Z' => stroke(letter_scancode(rune.to_ascii_lowercase()), true, false),
        '!' => stroke(2, true, false),
        '@' => stroke(3, true, false),
        '#' => stroke(4, true, false),
        '$' => stroke(5, true, false),
        '%' => stroke(6, true, false),
        '^' => stroke(7, true, false),
        '&' => stroke(8, true, false),
        '*' => stroke(9, true, false),
        '(' => stroke(10, true, false),
        ')' => stroke(11, true, false),
        '-' => stroke(12, false, false),
        '_' => stroke(12, true, false),
        '=' => stroke(13, false, false),
        '+' => stroke(13, true, false),
        '[' => stroke(26, false, false),
        '{' => stroke(26, true, false),
        ']' => stroke(27, false, false),
        '}' => stroke(27, true, false),
        ';' => stroke(39, false, false),
        ':' => stroke(39, true, false),
        '\'' => stroke(40, false, false),
        '"' => stroke(40, true, false),
        '`' => stroke(41, false, false),
        '~' => stroke(41, true, false),
        '\\' => stroke(43, false, false),
        '|' => stroke(43, true, false),
        ',' => stroke(51, false, false),
        '<' => stroke(51, true, false),
        '.' => stroke(52, false, false),
        '>' => stroke(52, true, false),
        '/' => stroke(53, false, false),
        '?' => stroke(53, true, false),
        _ => stroke(code::SPACE, false, false),
    }
}

fn letter_scancode(letter: char) -> u32 {
    match letter {
        'q' => 16,
        'w' => 17,
        'e' => 18,
        'r' => 19,
        't' => 20,
        'y' => 21,
        'u' => 22,
        'i' => 23,
        'o' => 24,
        'p' => 25,
        'a' => 30,
        's' => 31,
        'd' => 32,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        'z' => 44,
        'x' => 45,
        'c' => 46,
        'v' => 47,
        'b' => 48,
        'n' => 49,
        'm' => 50,
        _ => 30,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_and_shifted_letters() {
        assert_eq!(plan9_rune_to_evdev('q'), EvdevStroke { code: 16, shift: false, ctrl: false });
        assert_eq!(plan9_rune_to_evdev('A'), EvdevStroke { code: 30, shift: true, ctrl: false });
        assert_eq!(plan9_rune_to_evdev('?').code, 53);
        assert!(plan9_rune_to_evdev('?').shift);
    }

    #[test]
    fn control_chords_and_pua_navigation() {
        assert_eq!(plan9_rune_to_evdev('\x03'), EvdevStroke { code: 46, shift: false, ctrl: true });
        assert_eq!(plan9_rune_to_evdev('\u{F012}').code, code::RIGHT);
        assert_eq!(plan9_rune_to_evdev('\u{F800}').code, code::DOWN);
        assert_eq!(plan9_rune_to_evdev('\u{1F600}').code, code::SPACE);
        assert_eq!(plan9_rune_to_evdev('\x03').modifiers(), modifier::CONTROL);
    }
}
