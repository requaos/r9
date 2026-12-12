//! `iconv` — convert text between encodings (`iconv`).
//!
//! UTF-8, Latin-1, ASCII and UTF-16 (little and big endian) both ways.
//! Plan 9's own `iconv` converts image channels; this one converts text,
//! which is the name's meaning everywhere else.

use std::io::{Read, Write};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Latin1,
    Ascii,
    Utf16Le,
    Utf16Be,
}

fn parse_encoding(name: &str) -> Option<Encoding> {
    match name.to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" => Some(Encoding::Utf8),
        "latin1" | "latin-1" | "iso-8859-1" | "8859-1" => Some(Encoding::Latin1),
        "ascii" | "us-ascii" => Some(Encoding::Ascii),
        "utf-16le" | "utf16le" | "ucs-2le" => Some(Encoding::Utf16Le),
        "utf-16be" | "utf16be" | "ucs-2be" => Some(Encoding::Utf16Be),
        "utf-16" | "utf16" => Some(Encoding::Utf16Le),
        _ => None,
    }
}

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut from = Encoding::Utf8;
    let mut to = Encoding::Utf8;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-f" => {
                index += 1;
                match args.get(index).and_then(|value| parse_encoding(value)) {
                    Some(encoding) => from = encoding,
                    None => {
                        let _ = writeln!(err, "iconv: unknown encoding");
                        return 2;
                    }
                }
            }
            "-t" => {
                index += 1;
                match args.get(index).and_then(|value| parse_encoding(value)) {
                    Some(encoding) => to = encoding,
                    None => {
                        let _ = writeln!(err, "iconv: unknown encoding");
                        return 2;
                    }
                }
            }
            "-l" => {
                for name in ["UTF-8", "Latin1", "ASCII", "UTF-16LE", "UTF-16BE"] {
                    let _ = writeln!(out, "{name}");
                }
                return 0;
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: iconv [-f from] [-t to] [file]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    if names.len() > 1 {
        let _ = writeln!(err, "usage: iconv [-f from] [-t to] [file]");
        return 2;
    }
    let mut data = Vec::new();
    if let Some(name) = names.first() {
        match std::fs::read(name) {
            Ok(bytes) => data = bytes,
            Err(error) => {
                let _ = writeln!(err, "iconv: {name}: {error}");
                return 1;
            }
        }
    } else if let Err(error) = stdin.read_to_end(&mut data) {
        let _ = writeln!(err, "iconv: {error}");
        return 1;
    }
    let text = match decode(&data, from) {
        Ok(text) => text,
        Err(error) => {
            let _ = writeln!(err, "iconv: {error}");
            return 1;
        }
    };
    match encode(&text, to) {
        Ok(bytes) => {
            let _ = out.write_all(&bytes);
            0
        }
        Err(error) => {
            let _ = writeln!(err, "iconv: {error}");
            1
        }
    }
}

fn decode(data: &[u8], encoding: Encoding) -> Result<String, String> {
    match encoding {
        Encoding::Utf8 => String::from_utf8(data.to_vec()).map_err(|error| error.to_string()),
        Encoding::Latin1 => Ok(data.iter().map(|&byte| byte as char).collect()),
        Encoding::Ascii => {
            if data.iter().any(|&byte| byte >= 0x80) {
                return Err("byte is not ASCII".into());
            }
            Ok(data.iter().map(|&byte| byte as char).collect())
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            if !data.len().is_multiple_of(2) {
                return Err("odd number of UTF-16 bytes".into());
            }
            let mut units = Vec::with_capacity(data.len() / 2);
            for pair in data.chunks_exact(2) {
                units.push(match encoding {
                    Encoding::Utf16Le => u16::from_le_bytes([pair[0], pair[1]]),
                    _ => u16::from_be_bytes([pair[0], pair[1]]),
                });
            }
            if units.first() == Some(&0xfeff) {
                units.remove(0);
            }
            String::from_utf16(&units).map_err(|error| error.to_string())
        }
    }
}

fn encode(text: &str, encoding: Encoding) -> Result<Vec<u8>, String> {
    match encoding {
        Encoding::Utf8 => Ok(text.as_bytes().to_vec()),
        Encoding::Latin1 => text
            .chars()
            .map(|character| {
                if u32::from(character) <= 0xff {
                    Ok(character as u8)
                } else {
                    Err(format!("{character:?} is not Latin-1"))
                }
            })
            .collect(),
        Encoding::Ascii => text
            .chars()
            .map(|character| {
                if character.is_ascii() {
                    Ok(character as u8)
                } else {
                    Err(format!("{character:?} is not ASCII"))
                }
            })
            .collect(),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let mut bytes = Vec::new();
            for unit in text.encode_utf16() {
                match encoding {
                    Encoding::Utf16Le => bytes.extend_from_slice(&unit.to_le_bytes()),
                    _ => bytes.extend_from_slice(&unit.to_be_bytes()),
                }
            }
            Ok(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_round_trips() {
        assert_eq!(decode(&[0x41, 0xe9], Encoding::Latin1).unwrap(), "Aé");
        assert_eq!(encode("Aé", Encoding::Latin1).unwrap(), vec![0x41, 0xe9]);
        assert!(encode("☃", Encoding::Latin1).is_err());
    }

    #[test]
    fn utf16_both_ways() {
        let bytes = encode("Hi", Encoding::Utf16Le).unwrap();
        assert_eq!(bytes, vec![b'H', 0, b'i', 0]);
        assert_eq!(decode(&bytes, Encoding::Utf16Le).unwrap(), "Hi");
        assert_eq!(decode(&[0, b'H', 0, b'i'], Encoding::Utf16Be).unwrap(), "Hi");
        assert!(decode(&[0], Encoding::Utf16Le).is_err());
    }

    #[test]
    fn the_command_converts_utf8_to_latin1() {
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new("é".as_bytes().to_vec());
        assert_eq!(run(&["-t".into(), "latin1".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(out, vec![0xe9]);
        let mut out = Vec::new();
        assert_eq!(run(&["-l".into()], &mut std::io::empty(), &mut out, &mut Vec::new()), 0);
        assert!(String::from_utf8(out).unwrap().contains("UTF-8"));
        assert_eq!(
            run(
                &["-f".into(), "nope".into()],
                &mut std::io::empty(),
                &mut Vec::new(),
                &mut Vec::new()
            ),
            2
        );
    }
}
