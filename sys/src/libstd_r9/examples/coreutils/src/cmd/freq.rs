//! `freq` — byte or rune frequencies (`freq(1)`).

use std::collections::BTreeMap;
use std::io::{Read, Write};

#[derive(Clone, Copy, Default)]
struct Flags {
    decimal: bool,
    octal: bool,
    hex: bool,
    character: bool,
    runes: bool,
}

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut flags = Flags::default();
    let mut names = Vec::new();
    for argument in args {
        match argument.as_str() {
            "-d" => flags.decimal = true,
            "-o" => flags.octal = true,
            "-x" => flags.hex = true,
            "-c" => flags.character = true,
            "-r" => flags.runes = true,
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: freq [-cdorx] [file ...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
    }
    if !flags.decimal && !flags.octal && !flags.hex && !flags.character {
        flags.decimal = true;
        flags.octal = true;
        flags.hex = true;
        flags.character = true;
    }
    let mut failed = false;
    if names.is_empty() {
        let mut data = Vec::new();
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "freq: {error}");
            return 1;
        }
        show(&data, flags, out);
    } else {
        for name in &names {
            match std::fs::read(name) {
                Ok(data) => show(&data, flags, out),
                Err(error) => {
                    let _ = writeln!(err, "freq: open {name}: {error}");
                    failed = true;
                }
            }
        }
    }
    if failed { 1 } else { 0 }
}

fn show(data: &[u8], flags: Flags, out: &mut dyn Write) {
    let mut counts: BTreeMap<u32, u64> = BTreeMap::new();
    if flags.runes {
        for character in String::from_utf8_lossy(data).chars() {
            *counts.entry(character as u32).or_default() += 1;
        }
    } else {
        for &byte in data {
            *counts.entry(u32::from(byte)).or_default() += 1;
        }
    }
    for (value, count) in counts {
        if flags.decimal {
            let _ = write!(out, "{value:3} ");
        }
        if flags.octal {
            let _ = write!(out, "{value:03o} ");
        }
        if flags.hex {
            let _ = write!(out, "{value:02x} ");
        }
        if flags.character {
            let display = if (0x21..=0x7e).contains(&value) || (flags.runes && value > 0xa0) {
                char::from_u32(value).unwrap_or('-').to_string()
            } else {
                "-".to_string()
            };
            let _ = write!(out, "{display} ");
        }
        let _ = writeln!(out, "{count:8}");
    }
}

#[cfg(test)]
use crate::text;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_fields_are_the_donors() {
        let dir = text::scratch("freq");
        let file = dir.join("f");
        std::fs::write(&file, b"aab").unwrap();
        let mut out = Vec::new();
        assert_eq!(
            run(&[file.to_str().unwrap().into()], &mut std::io::empty(), &mut out, &mut Vec::new()),
            0
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            " 97 141 61 a        2\n 98 142 62 b        1\n"
        );
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_single_field_is_choosable() {
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(b"aba".to_vec());
        assert_eq!(run(&["-x".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "61        2\n62        1\n");
        assert_eq!(run(&["-z".into()], &mut std::io::empty(), &mut Vec::new(), &mut Vec::new()), 2);
    }
}
