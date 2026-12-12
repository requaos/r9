//! `unicode` — characters and their code points (`unicode(1)`).

use std::io::Write;

fn hex_digit(character: char) -> bool {
    character.is_ascii_hexdigit()
}

fn parse_hex(text: &str) -> Option<u32> {
    u32::from_str_radix(text, 16).ok()
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut numbers = false;
    let mut text = false;
    let mut operands = Vec::new();
    for argument in args {
        match argument.as_str() {
            "-n" => numbers = true,
            "-t" => text = true,
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(
                    err,
                    "unicode {{ [-t] hex hex ... | hexmin-hexmax ... | [-n] char ... }}"
                );
                return 2;
            }
            other => operands.push(other.to_string()),
        }
    }
    if operands.is_empty() {
        let _ = writeln!(
            err,
            "unicode {{ [-t] hex hex ... | hexmin-hexmax ... | [-n] char ... }}"
        );
        return 2;
    }
    if !numbers && operands[0].contains('-') {
        return range(&operands, out, err);
    }
    if numbers || !operands[0].chars().next().is_some_and(hex_digit) {
        return chars(&operands, out, err);
    }
    for operand in &operands {
        let Some(value) = parse_hex(operand) else {
            let _ = writeln!(err, "unicode: bad unicode value {operand}");
            return 1;
        };
        let Some(character) = char::from_u32(value) else {
            let _ = writeln!(err, "unicode: bad unicode value {operand}");
            return 1;
        };
        if text {
            let _ = write!(out, "{character}");
        } else {
            let _ = writeln!(out, "{character}");
        }
    }
    0
}

fn range(operands: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    for operand in operands {
        let Some((low, high)) = operand.split_once('-') else {
            let _ = writeln!(err, "unicode: bad range {operand}");
            return 1;
        };
        let (Some(low), Some(high)) = (parse_hex(low), parse_hex(high)) else {
            let _ = writeln!(err, "unicode: bad range {operand}");
            return 1;
        };
        if high < low {
            let _ = writeln!(err, "unicode: bad range {operand}");
            return 1;
        }
        let count = high - low + 1;
        for offset in 0..count {
            let value = low + offset;
            let character = char::from_u32(value).unwrap_or('\u{fffd}');
            let _ = write!(out, "{value:06x} {character}");
            if offset + 1 == count || (offset + 1) % 8 == 0 {
                let _ = writeln!(out);
            } else {
                let _ = write!(out, "\t");
            }
        }
    }
    0
}

fn chars(operands: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    for operand in operands {
        for character in operand.chars() {
            let _ = writeln!(out, "{:06x}", character as u32);
        }
    }
    let _ = err;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn a_range_is_eight_a_line() {
        let mut out = Vec::new();
        assert_eq!(run(&args(&["41-45"]), &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "000041 A\t000042 B\t000043 C\t000044 D\t000045 E\n");
    }

    #[test]
    fn characters_and_numbers_read_both_ways() {
        let mut out = Vec::new();
        assert_eq!(run(&args(&["41", "42"]), &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "A\nB\n");
        let mut out = Vec::new();
        assert_eq!(run(&args(&["-n", "AB"]), &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "000041\n000042\n");
        let mut out = Vec::new();
        assert_eq!(run(&args(&["-t", "41", "42"]), &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "AB");
    }

    #[test]
    fn bad_ranges_are_refused() {
        assert_eq!(run(&args(&["45-41"]), &mut Vec::new(), &mut Vec::new()), 1);
        assert_eq!(run(&args(&[]), &mut Vec::new(), &mut Vec::new()), 2);
    }
}
