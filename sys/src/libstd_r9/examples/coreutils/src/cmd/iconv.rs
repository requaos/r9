//! `iconv` — convert text between encodings (`iconv`).
//!
//! The labels and conversions are the WHATWG Encoding Standard's, through
//! `encoding_rs`: UTF-8, the ISO-8859 and CP125x pages, UTF-16, the CJK
//! encodings, KOI8 and the rest.  Plan 9's own `iconv` converts image
//! channels; this one converts text, which is the name's meaning
//! everywhere else.

use std::io::{Read, Write};

use encoding_rs::{Encoding, UTF_8};

/// The canonical names `-l` prints.
const ENCODINGS: &[&str] = &[
    "UTF-8",
    "UTF-16LE",
    "UTF-16BE",
    "ISO-8859-1",
    "ASCII",
    "ISO-8859-2",
    "ISO-8859-3",
    "ISO-8859-4",
    "ISO-8859-5",
    "ISO-8859-6",
    "ISO-8859-7",
    "ISO-8859-8",
    "ISO-8859-8-I",
    "ISO-8859-10",
    "ISO-8859-13",
    "ISO-8859-14",
    "ISO-8859-15",
    "ISO-8859-16",
    "IBM866",
    "KOI8-R",
    "KOI8-U",
    "macintosh",
    "windows-874",
    "windows-1250",
    "windows-1251",
    "windows-1252",
    "windows-1253",
    "windows-1254",
    "windows-1255",
    "windows-1256",
    "windows-1257",
    "windows-1258",
    "x-mac-cyrillic",
    "GBK",
    "gb18030",
    "Big5",
    "EUC-JP",
    "ISO-2022-JP",
    "Shift_JIS",
    "EUC-KR",
    "replacement",
    "x-user-defined",
];

/// The labels the old table knew that WHATWG spells differently.
fn parse_encoding(name: &str) -> Option<&'static Encoding> {
    let lower = name.trim().to_ascii_lowercase();
    let label = match lower.as_str() {
        "8859-1" | "latin-1" => "iso-8859-1",
        "utf16" | "utf16le" => "utf-16le",
        "utf16be" => "utf-16be",
        "ucs-2le" => "utf-16le",
        "ucs-2be" => "utf-16be",
        _ => lower.as_str(),
    };
    Encoding::for_label(label.as_bytes())
}

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut from = UTF_8;
    let mut to = UTF_8;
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
                for name in ENCODINGS {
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

fn decode(data: &[u8], encoding: &'static Encoding) -> Result<String, String> {
    let (text, _, had_errors) = encoding.decode(data);
    if had_errors {
        return Err(format!("invalid {} byte sequence", encoding.name()));
    }
    Ok(text.into_owned())
}

fn encode(text: &str, encoding: &'static Encoding) -> Result<Vec<u8>, String> {
    if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        let mut bytes = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            if encoding == encoding_rs::UTF_16LE {
                bytes.extend_from_slice(&unit.to_le_bytes());
            } else {
                bytes.extend_from_slice(&unit.to_be_bytes());
            }
        }
        return Ok(bytes);
    }
    let (bytes, _, had_errors) = encoding.encode(text);
    if had_errors {
        return Err(format!("text is not representable in {}", encoding.name()));
    }
    Ok(bytes.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_jis_round_trips() {
        let encoding = parse_encoding("shift-jis").unwrap();
        let bytes = encode("日本語", encoding).unwrap();
        assert_eq!(bytes, vec![0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea]);
        assert_eq!(decode(&bytes, encoding).unwrap(), "日本語");
        assert_eq!(decode(&[0x82, 0xa0], parse_encoding("sjis").unwrap()).unwrap(), "あ");
    }

    #[test]
    fn iso_8859_1_round_trips() {
        let encoding = parse_encoding("iso-8859-1").unwrap();
        assert_eq!(encode("Aé", encoding).unwrap(), vec![0x41, 0xe9]);
        assert_eq!(decode(&[0x41, 0xe9], encoding).unwrap(), "Aé");
        assert!(encode("☃", encoding).is_err());
        let windows = parse_encoding("cp1252").unwrap();
        assert_eq!(decode(&[0x80], windows).unwrap(), "€");
        assert_eq!(encode("€", windows).unwrap(), vec![0x80]);
    }

    #[test]
    fn utf16_both_ways() {
        let little = parse_encoding("utf-16le").unwrap();
        let bytes = encode("Hi", little).unwrap();
        assert_eq!(bytes, vec![b'H', 0, b'i', 0]);
        assert_eq!(decode(&bytes, little).unwrap(), "Hi");
        let big = parse_encoding("ucs-2be").unwrap();
        assert_eq!(encode("Hi", big).unwrap(), vec![0, b'H', 0, b'i']);
        assert_eq!(decode(&[0, b'H', 0, b'i'], big).unwrap(), "Hi");
        assert!(decode(&[0], little).is_err());
    }

    #[test]
    fn the_command_converts_utf8_to_latin1() {
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new("é".as_bytes().to_vec());
        assert_eq!(run(&["-t".into(), "latin1".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(out, vec![0xe9]);
        let mut out = Vec::new();
        assert_eq!(run(&["-l".into()], &mut std::io::empty(), &mut out, &mut Vec::new()), 0);
        let listed = String::from_utf8(out).unwrap();
        assert!(listed.contains("UTF-8"));
        assert!(listed.contains("Shift_JIS"));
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

    #[test]
    fn the_command_reads_shift_jis_on_stdin() {
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(vec![0x82, 0xa0]);
        assert_eq!(
            run(
                &["-f".into(), "shift_jis".into(), "-t".into(), "utf-8".into()],
                &mut input,
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(String::from_utf8(out).unwrap(), "あ");
    }
}
