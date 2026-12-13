//! `xd` — dump a file in hexadecimal, decimal or octal (`xd(1)`).
//!
//! Sixteen bytes a line: an offset, the units, and their printable form.
//! `-1`/`-2`/`-4`/`-8` choose a unit's size (the default is one byte),
//! `-o`/`-d`/`-x` its base, `-c` shows characters alone and `-b` is
//! one-byte octal.  A unit prints the bytes it spans in memory order, as
//! the donor's `swizz` does — `alph` under `-4x` is `616c7068`.

use std::io::{Read, Write};

const USAGE: &str = "usage: xd [-c] [-b] [-o|-d|-x] [-1|-2|-4|-8] [file ...]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    Octal,
    Decimal,
    Hex,
}

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut characters = false;
    let mut base = Base::Hex;
    let mut unit = 1usize;
    let mut names = Vec::new();
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'c' => characters = true,
                    'b' => {
                        base = Base::Octal;
                        unit = 1;
                    }
                    'w' => unit = 2,
                    'l' => unit = 4,
                    'v' => unit = 8,
                    '1' | '2' | '4' | '8' => unit = letter.to_digit(10).unwrap_or(1) as usize,
                    'o' => base = Base::Octal,
                    'd' => base = Base::Decimal,
                    'x' => base = Base::Hex,
                    'u' | 'r' | 's' | 'a' => {}
                    _ => {
                        let _ = writeln!(err, "{USAGE}");
                        return 2;
                    }
                }
            }
        } else {
            names.push(argument.as_str());
        }
    }
    if names.is_empty() {
        let mut data = Vec::new();
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "xd: {error}");
            return 1;
        }
        dump(&data, characters, base, unit, out);
        return 0;
    }
    let mut failed = false;
    for name in names {
        match std::fs::read(name) {
            Ok(data) => dump(&data, characters, base, unit, out),
            Err(error) => {
                let _ = writeln!(err, "xd: {name}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

fn dump(data: &[u8], characters: bool, base: Base, unit: usize, out: &mut dyn Write) {
    for (line, chunk) in data.chunks(16).enumerate() {
        let offset = line * 16;
        match base {
            Base::Octal => {
                let _ = write!(out, "{offset:07o}  ");
            }
            Base::Decimal => {
                let _ = write!(out, "{offset:07}  ");
            }
            Base::Hex => {
                let _ = write!(out, "{offset:07x}  ");
            }
        }
        if characters {
            let text: String = chunk
                .iter()
                .map(|&byte| if (0x20..0x7f).contains(&byte) { byte as char } else { '.' })
                .collect();
            let _ = writeln!(out, "{text}");
            continue;
        }
        for start in (0..16).step_by(unit) {
            let span = &chunk[start.min(chunk.len())..(start + unit).min(chunk.len())];
            if span.is_empty() {
                let _ = write!(out, "{}", " ".repeat(width(base, unit) + 1));
                continue;
            }
            let mut value: u64 = 0;
            for (at, &byte) in span.iter().enumerate() {
                value |= u64::from(byte) << (8 * (unit - 1 - at));
            }
            let digits = width(base, unit);
            let text = match base {
                Base::Octal => format!("{value:0digits$o}"),
                Base::Decimal => format!("{value:0digits$}"),
                Base::Hex => format!("{value:0digits$x}"),
            };
            let _ = write!(out, "{text} ");
        }
        let text: String = chunk
            .iter()
            .map(|&byte| if (0x20..0x7f).contains(&byte) { byte as char } else { '.' })
            .collect();
        let _ = writeln!(out, " {text}");
    }
}

/// The digits a unit of `unit` bytes takes in `base`, as the donor's
/// `dfmt` table gives them.
fn width(base: Base, unit: usize) -> usize {
    match (base, unit) {
        (Base::Octal, 1) => 3,
        (Base::Octal, 2) => 6,
        (Base::Octal, 4) => 11,
        (Base::Octal, _) => 22,
        (Base::Decimal, 1) => 3,
        (Base::Decimal, 2) => 5,
        (Base::Decimal, 4) => 10,
        (Base::Decimal, _) => 20,
        (Base::Hex, 1) => 2,
        (Base::Hex, 2) => 4,
        (Base::Hex, 4) => 8,
        (Base::Hex, _) => 16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump_of(data: &[u8], characters: bool, base: Base) -> String {
        let mut out = Vec::new();
        dump(data, characters, base, 1, &mut out);
        String::from_utf8(out).unwrap()
    }

    fn units_of(data: &[u8], base: Base, unit: usize) -> String {
        let mut out = Vec::new();
        dump(data, false, base, unit, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn sixteen_bytes_a_line_with_an_ascii_column() {
        let data = b"hello, world!\n\x01";
        let text = dump_of(data, false, Base::Hex);
        assert_eq!(text.lines().count(), 1);
        assert!(text.starts_with("0000000  68 65 6c 6c 6f 2c 20 77 6f 72 6c 64 21 0a 01 "));
        assert!(text.ends_with("hello, world!..\n"));
        let text = dump_of(&[b'A'; 20], false, Base::Hex);
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().nth(1).unwrap().starts_with("0000010  41 41 41 41"));
    }

    #[test]
    fn character_and_octal_modes() {
        assert_eq!(dump_of(b"abc\n", true, Base::Hex), "0000000  abc.\n");
        assert!(dump_of(b"A", false, Base::Octal).starts_with("0000000  101"));
        assert!(dump_of(b"A", false, Base::Decimal).starts_with("0000000  065"));
    }

    /// The tier-1 sweep's anchors: four-byte units, memory order.
    #[test]
    fn four_byte_units_read_in_memory_order() {
        let text = units_of(b"alpha bravo charlie\n", Base::Hex, 4);
        assert!(text.contains("616c7068"), "{text}");
        assert!(text.contains("63686172"), "{text}");
    }

    #[test]
    fn a_partial_tail_unit_is_zero_padded() {
        assert!(units_of(b"abc", Base::Hex, 4).starts_with("0000000  61626300 "));
        assert!(units_of(b"ab", Base::Hex, 2).starts_with("0000000  6162 "));
    }

    #[test]
    fn the_other_unit_sizes_and_bases_are_widths() {
        assert!(units_of(b"abcdefgh", Base::Hex, 8).starts_with("0000000  6162636465666768 "));
        assert!(units_of(b"ab", Base::Octal, 2).starts_with("0000000  060542 "));
    }
}
