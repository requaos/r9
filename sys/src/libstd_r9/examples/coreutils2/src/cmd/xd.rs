//! `xd` — dump a file in hexadecimal or octal (`xd(1)`).
//!
//! The default is sixteen bytes a line: an offset, the bytes, and their
//! printable form.  `-c` shows characters alone, `-b` octal bytes, and
//! `-o`/`-d`/`-x` choose the offset's base.

use std::io::{Read, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut characters = false;
    let mut octal = false;
    let mut address = 16u32;
    let mut names = Vec::new();
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'c' => characters = true,
                    'b' => octal = true,
                    'o' => address = 8,
                    'd' => address = 10,
                    'x' => address = 16,
                    'u' | 'r' | 's' => {}
                    _ => {
                        let _ = writeln!(err, "usage: xd [-c] [-b] [-o|-d|-x] [file ...]");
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
        dump(&data, characters, octal, address, out);
        return 0;
    }
    let mut failed = false;
    for name in names {
        match std::fs::read(name) {
            Ok(data) => dump(&data, characters, octal, address, out),
            Err(error) => {
                let _ = writeln!(err, "xd: {name}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

fn dump(data: &[u8], characters: bool, octal: bool, address: u32, out: &mut dyn Write) {
    for (line, chunk) in data.chunks(16).enumerate() {
        let offset = line * 16;
        match address {
            8 => {
                let _ = write!(out, "{offset:07o}  ");
            }
            10 => {
                let _ = write!(out, "{offset:07}  ");
            }
            _ => {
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
        for index in 0..16 {
            match chunk.get(index) {
                Some(&byte) if octal => {
                    let _ = write!(out, "{byte:03o} ");
                }
                Some(&byte) => {
                    let _ = write!(out, "{byte:02x} ");
                }
                None => {
                    let _ = write!(out, "   ");
                }
            }
        }
        let text: String = chunk
            .iter()
            .map(|&byte| if (0x20..0x7f).contains(&byte) { byte as char } else { '.' })
            .collect();
        let _ = writeln!(out, " {text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump_of(data: &[u8], characters: bool, octal: bool, address: u32) -> String {
        let mut out = Vec::new();
        dump(data, characters, octal, address, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn sixteen_bytes_a_line_with_an_ascii_column() {
        let data = b"hello, world!\n\x01";
        let text = dump_of(data, false, false, 16);
        assert_eq!(text.lines().count(), 1);
        assert!(text.starts_with("0000000  68 65 6c 6c 6f 2c 20 77 6f 72 6c 64 21 0a 01 "));
        assert!(text.ends_with("hello, world!..\n"));
        let text = dump_of(&[b'A'; 20], false, false, 16);
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().nth(1).unwrap().starts_with("0000010  41 41 41 41"));
    }

    #[test]
    fn character_and_octal_modes() {
        assert_eq!(dump_of(b"abc\n", true, false, 16), "0000000  abc.\n");
        assert!(dump_of(b"A", false, true, 8).starts_with("0000000  101"));
    }
}
