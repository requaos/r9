//! `ascii` — the ASCII table, names and numbers (`ascii(1)`).

use std::io::Write;

const NAMES: [&str; 128] = [
    "nul", "soh", "stx", "etx", "eot", "enq", "ack", "bel", "bs ", "ht ", "nl ", "vt ", "np ",
    "cr ", "so ", "si ", "dle", "dc1", "dc2", "dc3", "dc4", "nak", "syn", "etb", "can", "em ",
    "sub", "esc", "fs ", "gs ", "rs ", "us ", "sp ", " ! ", " \" ", " # ", " $ ", " % ", " & ",
    " ' ", " ( ", " ) ", " * ", " + ", " , ", " - ", " . ", " / ", " 0 ", " 1 ", " 2 ", " 3 ",
    " 4 ", " 5 ", " 6 ", " 7 ", " 8 ", " 9 ", " : ", " ; ", " < ", " = ", " > ", " ? ", " @ ",
    " A ", " B ", " C ", " D ", " E ", " F ", " G ", " H ", " I ", " J ", " K ", " L ", " M ",
    " N ", " O ", " P ", " Q ", " R ", " S ", " T ", " U ", " V ", " W ", " X ", " Y ", " Z ",
    " [ ", " \\ ", " ] ", " ^ ", " _ ", " ` ", " a ", " b ", " c ", " d ", " e ", " f ", " g ",
    " h ", " i ", " j ", " k ", " l ", " m ", " n ", " o ", " p ", " q ", " r ", " s ", " t ",
    " u ", " v ", " w ", " x ", " y ", " z ", " { ", " | ", " } ", " ~ ", "del",
];

#[derive(Clone, Copy)]
struct Options {
    base: u32,
    columns: u32,
    count: usize,
    text: u8,
    strip: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { base: 16, columns: 2, count: 128, text: 1, strip: false }
    }
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut options = Options::default();
    let mut operands = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument.starts_with('-') && argument != "-" && !operands.is_empty() {
            // After the first operand, a dash word is text.
            operands.push(argument.clone());
            index += 1;
            continue;
        }
        if argument.starts_with('-') && argument != "-" {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut at = 0;
            while at < letters.len() {
                match letters[at] {
                    '8' => options.count = 256,
                    'd' => options.base = 10,
                    'o' => options.base = 8,
                    'x' => options.base = 16,
                    'n' => options.text = 0,
                    't' => {
                        options.strip = true;
                        options.text = 2;
                    }
                    'c' => options.text = 2,
                    'b' => {
                        at += 1;
                        let value: String = letters[at..].iter().collect();
                        let value = if value.is_empty() {
                            index += 1;
                            args.get(index).cloned().unwrap_or_default()
                        } else {
                            value
                        };
                        match value.parse::<u32>() {
                            Ok(base) if (2..=36).contains(&base) => options.base = base,
                            _ => {
                                let _ = writeln!(err, "usage: ascii [-8cnt] [-dox | -b n] [text]");
                                return 2;
                            }
                        }
                        at = letters.len();
                        continue;
                    }
                    _ => {
                        let _ = writeln!(err, "usage: ascii [-8cnt] [-dox | -b n] [text]");
                        return 2;
                    }
                }
                at += 1;
            }
            options.columns = column_count(options.base);
        } else {
            operands.push(argument.clone());
        }
        index += 1;
    }
    if operands.is_empty() {
        for value in 0..options.count {
            let _ = write!(
                out,
                "|{} {}",
                number(value as u32, options.base, options.columns),
                name(value)
            );
            if value % 8 == 7 {
                let _ = writeln!(out, "|");
            }
        }
        let _ = writeln!(out);
        return 0;
    }
    let mut text = options.text;
    if text == 1 {
        text = if operands[0].chars().all(|character| digit(character, options.base).is_some()) {
            2
        } else {
            0
        };
    }
    for operand in &operands {
        if text != 0 {
            let mut value = 0u32;
            for character in operand.chars() {
                match digit(character, options.base) {
                    Some(digit) => value = value.wrapping_mul(options.base).wrapping_add(digit),
                    None => {
                        let _ = writeln!(err, "ascii: bad input char {character}");
                        return 1;
                    }
                }
            }
            let value = (value & 0xff) as u8;
            if options.strip {
                let _ = out.write_all(&[value]);
            } else {
                let _ = writeln!(out, "{}", name(value as usize));
            }
        } else {
            for byte in operand.bytes() {
                let _ = writeln!(out, "{}", number(u32::from(byte), options.base, options.columns));
            }
        }
    }
    0
}

fn digit(character: char, base: u32) -> Option<u32> {
    let value = character.to_digit(36)?;
    if value < base { Some(value) } else { None }
}

fn column_count(base: u32) -> u32 {
    match base {
        2 => 7,
        3..=5 => 4,
        6..=9 => 3,
        10..=11 => 3,
        _ => 2,
    }
}

fn number(value: u32, base: u32, columns: u32) -> String {
    let digits = "0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = String::new();
    let mut value = value;
    for _ in 0..columns {
        out.insert(0, digits.as_bytes()[(value % base) as usize] as char);
        value /= base;
    }
    out
}

fn name(value: usize) -> String {
    if value < NAMES.len() {
        NAMES[value].to_string()
    } else if value < 256 {
        format!("x{value:02x}")
    } else {
        format!("u{value:04x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_rows_of_eight() {
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 17);
        assert!(lines[0].starts_with("|00 nul|01 soh|02 stx|03 etx|"));
        assert!(lines[0].ends_with('|'));
    }

    #[test]
    fn a_number_names_a_character() {
        let mut out = Vec::new();
        assert_eq!(run(&["41".to_string()], &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), " A \n");
        let mut out = Vec::new();
        assert_eq!(run(&["-d".to_string(), "65".to_string()], &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), " A \n");
        let mut out = Vec::new();
        assert_eq!(run(&["A".to_string()], &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "nl \n");
        let mut out = Vec::new();
        assert_eq!(run(&["-n".to_string(), "A".to_string()], &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "41\n");
    }
}
