//! `usb/kb`: HID boot keyboard and mouse reports translated to text and
//! motion.

use std::collections::BTreeSet;

/// A boot keyboard report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardReport {
    /// Modifier bits: 1 left ctrl, 2 left shift, 4 left alt, 8 left gui,
    /// 16 right ctrl, 32 right shift, 64 right alt, 128 right gui.
    pub modifiers: u8,
    /// The six simultaneously held usages.
    pub keys: [u8; 6],
}

impl KeyboardReport {
    /// Parse an 8-byte boot report.
    pub fn parse(report: &[u8]) -> Option<Self> {
        if report.len() < 8 {
            return None;
        }
        let mut keys = [0u8; 6];
        keys.copy_from_slice(&report[2..8]);
        Some(Self { modifiers: report[0], keys })
    }

    /// Whether a modifier is down.
    pub fn modifier(&self, mask: u8) -> bool {
        self.modifiers & mask != 0
    }
}

/// What changed between two reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyboardEvent {
    /// Usages pressed this report.
    pub pressed: Vec<u8>,
    /// Usages released this report.
    pub released: Vec<u8>,
    /// The characters the new keys produce.
    pub text: String,
}

/// A keyboard state machine.
#[derive(Clone, Debug, Default)]
pub struct Keyboard {
    held: BTreeSet<u8>,
    modifiers: u8,
    caps_lock: bool,
}

impl Keyboard {
    /// A keyboard.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one boot report.
    pub fn feed(&mut self, report: &KeyboardReport) -> KeyboardEvent {
        let current: BTreeSet<u8> = report.keys.iter().copied().filter(|&key| key != 0).collect();
        let pressed: Vec<u8> = current.difference(&self.held).copied().collect();
        let released: Vec<u8> = self.held.difference(&current).copied().collect();
        if pressed.contains(&0x39) {
            self.caps_lock = !self.caps_lock;
        }
        self.modifiers = report.modifiers;
        self.held = current;
        let shift = report.modifier(0x02) || report.modifier(0x20);
        let mut text = String::new();
        for usage in &pressed {
            if let Some(ch) = usage_to_char(*usage, shift, self.caps_lock) {
                text.push(ch);
            }
        }
        KeyboardEvent { pressed, released, text }
    }

    /// The keys currently down.
    pub fn held(&self) -> &BTreeSet<u8> {
        &self.held
    }

    /// Whether caps lock is on.
    pub fn caps_lock(&self) -> bool {
        self.caps_lock
    }
}

fn usage_to_char(usage: u8, shift: bool, caps: bool) -> Option<char> {
    let plain = match usage {
        0x04..=0x1d => {
            let letter = (b'a' + (usage - 0x04)) as char;
            return Some(if shift ^ caps { letter.to_ascii_uppercase() } else { letter });
        }
        0x1e..=0x26 => (b'1' + (usage - 0x1e)) as char,
        0x27 => '0',
        0x28 => return Some('\n'),
        0x29 => return Some('\u{1b}'),
        0x2a => return Some('\u{8}'),
        0x2b => return Some('\t'),
        0x2c => ' ',
        0x2d => '-',
        0x2e => '=',
        0x2f => '[',
        0x30 => ']',
        0x31 => '\\',
        0x32 => ';',
        0x33 => '\'',
        0x34 => '`',
        0x35 => ',',
        0x36 => '.',
        0x37 => '/',
        _ => return None,
    };
    if !shift {
        return Some(plain);
    }
    Some(match plain {
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        '`' => '~',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        other => other,
    })
}

/// A boot mouse report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseReport {
    /// Button bits: 1 left, 2 right, 4 middle.
    pub buttons: u8,
    /// Relative X.
    pub dx: i8,
    /// Relative Y.
    pub dy: i8,
    /// Wheel, when the report is four bytes.
    pub wheel: i8,
}

impl MouseReport {
    /// Parse a three- or four-byte report.
    pub fn parse(report: &[u8]) -> Option<Self> {
        if report.len() < 3 {
            return None;
        }
        Some(Self {
            buttons: report[0],
            dx: report[1] as i8,
            dy: report[2] as i8,
            wheel: report.get(3).copied().unwrap_or(0) as i8,
        })
    }

    /// The Plan 9 mouse line.
    pub fn to_line(&self) -> String {
        format!("m {} {} {}\n", self.dx, self.dy, self.buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(modifiers: u8, keys: &[u8]) -> KeyboardReport {
        let mut array = [0u8; 6];
        array[..keys.len()].copy_from_slice(keys);
        KeyboardReport { modifiers, keys: array }
    }

    #[test]
    fn letters_digits_and_shift_work() {
        let mut keyboard = Keyboard::new();
        let event = keyboard.feed(&report(0, &[0x04]));
        assert_eq!(event.text, "a");
        assert_eq!(event.pressed, vec![0x04]);
        let event = keyboard.feed(&report(0x02, &[0x04]));
        assert_eq!(event.text, "");
        let event = keyboard.feed(&report(0x02, &[0x04, 0x05]));
        assert_eq!(event.text, "B");
        let event = keyboard.feed(&report(0, &[]));
        assert_eq!(event.released, vec![0x04, 0x05]);
        let event = keyboard.feed(&report(0, &[0x1e]));
        assert_eq!(event.text, "1");
        let event = keyboard.feed(&report(0, &[0x2d]));
        assert_eq!(event.text, "-");
        keyboard.feed(&report(0, &[]));
        let event = keyboard.feed(&report(0x02, &[0x2d]));
        assert_eq!(event.text, "_");
    }

    #[test]
    fn caps_lock_and_special_keys() {
        let mut keyboard = Keyboard::new();
        let event = keyboard.feed(&report(0x02, &[0x04]));
        assert_eq!(event.text, "A");
        keyboard.feed(&report(0, &[0x04]));
        assert!(!keyboard.caps_lock());
        let event = keyboard.feed(&report(0, &[0x39]));
        assert!(event.text.is_empty());
        assert!(keyboard.caps_lock());
        let event = keyboard.feed(&report(0, &[0x05]));
        assert_eq!(event.text, "B");
        let event = keyboard.feed(&report(0, &[0x28]));
        assert_eq!(event.text, "\n");
        let event = keyboard.feed(&report(0, &[0x2c]));
        assert_eq!(event.text, " ");
    }

    #[test]
    fn mouse_reports_decode() {
        let report = MouseReport::parse(&[1, 0xff, 2, 0xff]).unwrap();
        assert_eq!(report.buttons, 1);
        assert_eq!(report.dx, -1);
        assert_eq!(report.dy, 2);
        assert_eq!(report.wheel, -1);
        assert_eq!(report.to_line(), "m -1 2 1\n");
        assert!(MouseReport::parse(&[0]).is_none());
    }
}
