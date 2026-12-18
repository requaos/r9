//! `/dev/cons` rune to GPUI-shaped keystroke translation.

use r9_draw::input::KeyEvent;

/// Plan 9 Private Use Area function and navigation runes.
pub const K_F1: char = '\u{F001}';
pub const K_F2: char = '\u{F002}';
pub const K_F3: char = '\u{F003}';
pub const K_F4: char = '\u{F004}';
pub const K_F5: char = '\u{F005}';
pub const K_F6: char = '\u{F006}';
pub const K_F7: char = '\u{F007}';
pub const K_F8: char = '\u{F008}';
pub const K_F9: char = '\u{F009}';
pub const K_F10: char = '\u{F00A}';
pub const K_F11: char = '\u{F00B}';
pub const K_F12: char = '\u{F00C}';
pub const K_HOME: char = '\u{F00D}';
pub const K_UP: char = '\u{F00E}';
pub const K_PGUP: char = '\u{F00F}';
pub const K_LEFT: char = '\u{F011}';
pub const K_RIGHT: char = '\u{F012}';
pub const K_PGDOWN: char = '\u{F013}';
pub const K_INS: char = '\u{F014}';
pub const K_END: char = '\u{F018}';
pub const K_DOWN: char = '\u{F800}';
pub const K_DEL: char = '\u{007F}';

/// The modifier bits GPUI keybindings inspect.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub platform: bool,
    pub function: bool,
}

/// A key identity plus the modifiers Plan 9 encoded in the rune; these
/// describe this key only and never reach pointer events.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Keystroke {
    pub modifiers: Modifiers,
    pub key: String,
    pub key_char: Option<String>,
}

impl Keystroke {
    pub fn new(key: impl Into<String>) -> Self {
        Self { modifiers: Modifiers::default(), key: key.into(), key_char: None }
    }
}

/// One translated key press.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyDownEvent {
    pub keystroke: Keystroke,
    pub text: Option<String>,
    pub is_held: bool,
}

/// One translated key release.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyUpEvent {
    pub keystroke: Keystroke,
}

/// Convert a raw rune into the GPUI key name, modifiers and committed text.
pub fn rune_to_keystroke(rune: char) -> Keystroke {
    let mut modifiers = Modifiers::default();

    let (key, key_char): (String, Option<String>) = match rune {
        '\u{0008}' => ("backspace".into(), None),
        '\t' => ("tab".into(), Some("\t".into())),
        '\n' | '\r' => ("enter".into(), Some("\n".into())),
        '\x1b' => ("escape".into(), None),
        K_DEL => ("delete".into(), None),
        ' ' => ("space".into(), Some(" ".into())),

        K_UP => ("up".into(), None),
        K_DOWN | '\u{F080}' => ("down".into(), None),
        K_LEFT => ("left".into(), None),
        K_RIGHT => ("right".into(), None),
        K_HOME => ("home".into(), None),
        K_END => ("end".into(), None),
        K_PGUP => ("pageup".into(), None),
        K_PGDOWN => ("pagedown".into(), None),
        K_INS => ("insert".into(), None),
        K_F1 => ("f1".into(), None),
        K_F2 => ("f2".into(), None),
        K_F3 => ("f3".into(), None),
        K_F4 => ("f4".into(), None),
        K_F5 => ("f5".into(), None),
        K_F6 => ("f6".into(), None),
        K_F7 => ("f7".into(), None),
        K_F8 => ("f8".into(), None),
        K_F9 => ("f9".into(), None),
        K_F10 => ("f10".into(), None),
        K_F11 => ("f11".into(), None),
        K_F12 => ("f12".into(), None),

        c @ '\x01'..='\x1a' => {
            modifiers.control = true;
            let letter = ((c as u8) - 1 + b'a') as char;
            (letter.to_string(), None)
        }

        c if c.is_ascii_uppercase() => {
            modifiers.shift = true;
            (c.to_ascii_lowercase().to_string(), Some(c.to_string()))
        }

        c if !c.is_control() => {
            let text = c.to_string();
            (text.clone(), Some(text))
        }

        _ => ("unknown".into(), None),
    };

    Keystroke { modifiers, key, key_char }
}

/// Translate one raw `Keyboardctl` event.
pub fn key_event_to_keystroke(event: KeyEvent) -> Keystroke {
    rune_to_keystroke(event.rune)
}
