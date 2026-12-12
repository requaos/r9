//! `tcs`: character-set transcoding between UTF-8, Latin-1, ASCII,
//! CP1252, UTF-16 and the basic Shift-JIS/EUC-JP ranges.

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Charset {
    Utf8,
    Latin1,
    Cp1252,
    Ascii,
    Utf16Le,
    Utf16Be,
    ShiftJis,
    EucJp,
}

impl Charset {
    pub fn parse(name: &str) -> Option<Charset> {
        Some(match name.to_ascii_lowercase().replace(['-', '_', ' '], "").as_str() {
            "utf8" | "utf" => Charset::Utf8,
            "latin1" | "iso88591" | "88591" => Charset::Latin1,
            "cp1252" | "windows1252" => Charset::Cp1252,
            "ascii" | "usascii" => Charset::Ascii,
            "utf16le" | "utf16" => Charset::Utf16Le,
            "utf16be" => Charset::Utf16Be,
            "shiftjis" | "sjis" | "cp932" => Charset::ShiftJis,
            "eucjp" | "euc" => Charset::EucJp,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Charset::Utf8 => "utf8",
            Charset::Latin1 => "latin1",
            Charset::Cp1252 => "cp1252",
            Charset::Ascii => "ascii",
            Charset::Utf16Le => "utf16le",
            Charset::Utf16Be => "utf16be",
            Charset::ShiftJis => "shiftjis",
            Charset::EucJp => "eucjp",
        }
    }
}

pub fn decode(data: &[u8], charset: Charset) -> String {
    match charset {
        Charset::Utf8 => String::from_utf8_lossy(data).to_string(),
        Charset::Latin1 => data.iter().map(|byte| *byte as char).collect(),
        Charset::Cp1252 => data.iter().map(|byte| cp1252_decode(*byte)).collect(),
        Charset::Ascii => data
            .iter()
            .map(|byte| if *byte < 0x80 { *byte as char } else { '\u{FFFD}' })
            .collect(),
        Charset::Utf16Le => decode_utf16(data, true),
        Charset::Utf16Be => decode_utf16(data, false),
        Charset::ShiftJis => decode_shift_jis(data),
        Charset::EucJp => decode_euc_jp(data),
    }
}

pub fn encode(text: &str, charset: Charset) -> Vec<u8> {
    match charset {
        Charset::Utf8 => text.as_bytes().to_vec(),
        Charset::Latin1 => text
            .chars()
            .map(|ch| if (ch as u32) <= 0xFF { ch as u8 } else { b'?' })
            .collect(),
        Charset::Cp1252 => text.chars().map(cp1252_encode).collect(),
        Charset::Ascii => text
            .chars()
            .map(|ch| if ch.is_ascii() { ch as u8 } else { b'?' })
            .collect(),
        Charset::Utf16Le => {
            let mut out = Vec::new();
            for unit in text.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out
        }
        Charset::Utf16Be => {
            let mut out = Vec::new();
            for unit in text.encode_utf16() {
                out.extend_from_slice(&unit.to_be_bytes());
            }
            out
        }
        Charset::ShiftJis => encode_shift_jis(text),
        Charset::EucJp => encode_euc_jp(text),
    }
}

fn decode_utf16(data: &[u8], little_endian: bool) -> String {
    let mut units = Vec::with_capacity(data.len() / 2);
    for chunk in data.chunks_exact(2) {
        let value = if little_endian {
            u16::from_le_bytes([chunk[0], chunk[1]])
        } else {
            u16::from_be_bytes([chunk[0], chunk[1]])
        };
        units.push(value);
    }
    String::from_utf16_lossy(&units)
}

fn cp1252_decode(byte: u8) -> char {
    match byte {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        0x81 | 0x8D | 0x8F | 0x90 | 0x9D => '\u{FFFD}',
        other => other as char,
    }
}

fn cp1252_encode(ch: char) -> u8 {
    match ch {
        '€' => 0x80,
        '‚' => 0x82,
        'ƒ' => 0x83,
        '„' => 0x84,
        '…' => 0x85,
        '†' => 0x86,
        '‡' => 0x87,
        'ˆ' => 0x88,
        '‰' => 0x89,
        'Š' => 0x8A,
        '‹' => 0x8B,
        'Œ' => 0x8C,
        'Ž' => 0x8E,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '˜' => 0x98,
        '™' => 0x99,
        'š' => 0x9A,
        '›' => 0x9B,
        'œ' => 0x9C,
        'ž' => 0x9E,
        'Ÿ' => 0x9F,
        other if (other as u32) <= 0xFF => other as u8,
        _ => b'?',
    }
}

fn decode_shift_jis(data: &[u8]) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < data.len() {
        let byte = data[index];
        if byte < 0x80 {
            out.push(byte as char);
            index += 1;
        } else if (0xA1..=0xDF).contains(&byte) {
            out.push(char::from_u32(0xFF61 + (byte as u32 - 0xA1)).unwrap_or('\u{FFFD}'));
            index += 1;
        } else if let Some(&trail) = data.get(index + 1) {
            let code = (byte as u32) << 8 | trail as u32;
            out.push(shift_jis_char(code));
            index += 2;
        } else {
            out.push('\u{FFFD}');
            index += 1;
        }
    }
    out
}

fn shift_jis_char(code: u32) -> char {
    if (0x829F..=0x82F1).contains(&code) {
        char::from_u32(0x3041 + code - 0x829F).unwrap_or('\u{FFFD}')
    } else if (0x8340..=0x8396).contains(&code) {
        char::from_u32(0x30A1 + code - 0x8340).unwrap_or('\u{FFFD}')
    } else {
        '\u{FFFD}'
    }
}

fn encode_shift_jis(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for ch in text.chars() {
        let code = ch as u32;
        if code < 0x80 {
            out.push(code as u8);
        } else if (0xFF61..=0xFF9F).contains(&code) {
            out.push((0xA1 + code - 0xFF61) as u8);
        } else if (0x3041..=0x3093).contains(&code) {
            let value = 0x829F + code - 0x3041;
            out.extend_from_slice(&[(value >> 8) as u8, (value & 0xFF) as u8]);
        } else if (0x30A1..=0x30F6).contains(&code) {
            let value = 0x8340 + code - 0x30A1;
            out.extend_from_slice(&[(value >> 8) as u8, (value & 0xFF) as u8]);
        } else {
            out.push(b'?');
        }
    }
    out
}

fn decode_euc_jp(data: &[u8]) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < data.len() {
        let byte = data[index];
        if byte < 0x80 {
            out.push(byte as char);
            index += 1;
        } else if byte == 0x8E {
            if let Some(&trail) = data.get(index + 1) {
                if (0xA1..=0xDF).contains(&trail) {
                    out.push(char::from_u32(0xFF61 + (trail as u32 - 0xA1)).unwrap_or('\u{FFFD}'));
                } else {
                    out.push('\u{FFFD}');
                }
                index += 2;
            } else {
                out.push('\u{FFFD}');
                index += 1;
            }
        } else if let Some(&trail) = data.get(index + 1) {
            let code = (byte as u32) << 8 | trail as u32;
            out.push(euc_char(code));
            index += 2;
        } else {
            out.push('\u{FFFD}');
            index += 1;
        }
    }
    out
}

fn euc_char(code: u32) -> char {
    if (0xA4A1..=0xA4F3).contains(&code) {
        char::from_u32(0x3041 + code - 0xA4A1).unwrap_or('\u{FFFD}')
    } else if (0xA5A1..=0xA5F6).contains(&code) {
        char::from_u32(0x30A1 + code - 0xA5A1).unwrap_or('\u{FFFD}')
    } else {
        '\u{FFFD}'
    }
}

fn encode_euc_jp(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for ch in text.chars() {
        let code = ch as u32;
        if code < 0x80 {
            out.push(code as u8);
        } else if (0xFF61..=0xFF9F).contains(&code) {
            out.extend_from_slice(&[0x8E, (0xA1 + code - 0xFF61) as u8]);
        } else if (0x3041..=0x3093).contains(&code) {
            let value = 0xA4A1 + code - 0x3041;
            out.extend_from_slice(&[(value >> 8) as u8, (value & 0xFF) as u8]);
        } else if (0x30A1..=0x30F6).contains(&code) {
            let value = 0xA5A1 + code - 0x30A1;
            out.extend_from_slice(&[(value >> 8) as u8, (value & 0xFF) as u8]);
        } else {
            out.push(b'?');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Charset, decode, encode};

    #[test]
    fn utf8_utf16_and_latin1_round_trip() {
        let text = "Hello, world — café";
        let utf8 = encode(text, Charset::Utf8);
        assert_eq!(decode(&utf8, Charset::Utf8), text);
        for charset in [Charset::Utf16Le, Charset::Utf16Be] {
            let encoded = encode(text, charset);
            assert_eq!(decode(&encoded, charset), text);
            assert_eq!(encoded.len(), text.encode_utf16().count() * 2);
        }
        let latin = "café";
        assert_eq!(decode(&encode(latin, Charset::Latin1), Charset::Latin1), latin);
        assert_eq!(encode("é", Charset::Latin1), vec![0xE9]);
        assert_eq!(decode(&[0xFF], Charset::Latin1), "ÿ");
    }

    #[test]
    fn cp1252_uses_its_private_range() {
        let text = "€ “quotes” •";
        let bytes = encode(text, Charset::Cp1252);
        assert_eq!(decode(&bytes, Charset::Cp1252), text);
        assert_eq!(encode("€", Charset::Cp1252), vec![0x80]);
        assert_eq!(decode(&[0x93], Charset::Cp1252), "“");
    }

    #[test]
    fn ascii_replaces_non_ascii() {
        let bytes = encode("abcé", Charset::Ascii);
        assert_eq!(bytes, b"abc?");
        assert_eq!(decode(&[b'a', 0x80], Charset::Ascii), "a\u{FFFD}");
    }

    #[test]
    fn shift_jis_and_euc_basics() {
        let hiragana = "あいう";
        let sjis = encode(hiragana, Charset::ShiftJis);
        assert_eq!(&sjis[..2], &[0x82, 0xA0]);
        assert_eq!(decode(&sjis, Charset::ShiftJis), hiragana);
        let euc = encode(hiragana, Charset::EucJp);
        assert_eq!(&euc[..2], &[0xA4, 0xA2]);
        assert_eq!(decode(&euc, Charset::EucJp), hiragana);
        let katakana = "アイウ";
        assert_eq!(decode(&encode(katakana, Charset::ShiftJis), Charset::ShiftJis), katakana);
        assert_eq!(decode(&encode("ｱｲ", Charset::EucJp), Charset::EucJp), "ｱｲ");
    }

    #[test]
    fn names_are_forgiving() {
        assert_eq!(Charset::parse("UTF-8"), Some(Charset::Utf8));
        assert_eq!(Charset::parse("ISO-8859-1"), Some(Charset::Latin1));
        assert_eq!(Charset::parse("Shift_JIS"), Some(Charset::ShiftJis));
        assert_eq!(Charset::parse("nope"), None);
        assert_eq!(Charset::Utf16Le.name(), "utf16le");
    }
}
