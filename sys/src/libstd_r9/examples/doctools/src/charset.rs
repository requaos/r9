//! `tcs`: character-set transcoding over `encoding_rs`' WHATWG tables.
//! Plan 9's names and the MIME spellings are both accepted.

use encoding_rs::Encoding;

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
    Iso8859_2,
    Iso8859_3,
    Iso8859_4,
    Iso8859_5,
    Iso8859_6,
    Iso8859_7,
    Iso8859_8,
    Iso8859_9,
    Iso8859_10,
    Iso8859_11,
    Iso8859_13,
    Iso8859_14,
    Iso8859_15,
    Iso8859_16,
    Gbk,
    Gb18030,
    Big5,
    EucKr,
    Koi8R,
    Iso2022Jp,
}

impl Charset {
    pub fn parse(name: &str) -> Option<Charset> {
        let normalized = name.to_ascii_lowercase().replace(['-', '_', ' '], "");
        Some(match normalized.as_str() {
            "utf8" | "utf" => Charset::Utf8,
            "latin1" | "iso88591" | "88591" => Charset::Latin1,
            "cp1252" | "windows1252" | "xcp1252" | "microsoft" => Charset::Cp1252,
            "ascii" | "usascii" => Charset::Ascii,
            "utf16le" | "utf16" | "unicode" | "unicodele" => Charset::Utf16Le,
            "utf16be" | "unicodebe" => Charset::Utf16Be,
            "shiftjis" | "sjis" | "cp932" | "mskanji" | "windows31j" => Charset::ShiftJis,
            "eucjp" | "ujis" => Charset::EucJp,
            "88592" | "iso88592" | "latin2" => Charset::Iso8859_2,
            "88593" | "iso88593" | "latin3" => Charset::Iso8859_3,
            "88594" | "iso88594" | "latin4" => Charset::Iso8859_4,
            "88595" | "iso88595" => Charset::Iso8859_5,
            "88596" | "iso88596" => Charset::Iso8859_6,
            "88597" | "iso88597" | "greek" => Charset::Iso8859_7,
            "88598" | "iso88598" | "hebrew" => Charset::Iso8859_8,
            "88599" | "iso88599" | "latin5" => Charset::Iso8859_9,
            "885910" | "iso885910" | "latin6" => Charset::Iso8859_10,
            "885911" | "iso885911" | "tis" | "tis620" => Charset::Iso8859_11,
            "885913" | "iso885913" | "latin7" => Charset::Iso8859_13,
            "885914" | "iso885914" | "latin8" => Charset::Iso8859_14,
            "885915" | "iso885915" | "latin9" => Charset::Iso8859_15,
            "885916" | "iso885916" | "latin10" => Charset::Iso8859_16,
            "gbk" | "gb2312" | "gb" | "xgbk" => Charset::Gbk,
            "gb18030" => Charset::Gb18030,
            "big5" | "cnbig5" | "csbig5" => Charset::Big5,
            "euckr" | "euck" | "ksc5601" | "cseuckr" => Charset::EucKr,
            "koi8r" | "koi8" | "cskoi8r" => Charset::Koi8R,
            "jiskanji" | "iso2022jp" | "jis" => Charset::Iso2022Jp,
            _ => return Charset::from_label(name),
        })
    }

    /// The remaining WHATWG labels (`gb_2312-80`, `x-sjis`, `l1`, …).
    fn from_label(label: &str) -> Option<Charset> {
        let encoding = Encoding::for_label(label.trim().as_bytes())?;
        Some(if encoding == encoding_rs::UTF_8 {
            Charset::Utf8
        } else if encoding == encoding_rs::UTF_16LE {
            Charset::Utf16Le
        } else if encoding == encoding_rs::UTF_16BE {
            Charset::Utf16Be
        } else if encoding == encoding_rs::SHIFT_JIS {
            Charset::ShiftJis
        } else if encoding == encoding_rs::EUC_JP {
            Charset::EucJp
        } else if encoding == encoding_rs::GBK {
            Charset::Gbk
        } else if encoding == encoding_rs::GB18030 {
            Charset::Gb18030
        } else if encoding == encoding_rs::BIG5 {
            Charset::Big5
        } else if encoding == encoding_rs::EUC_KR {
            Charset::EucKr
        } else if encoding == encoding_rs::KOI8_R {
            Charset::Koi8R
        } else if encoding == encoding_rs::ISO_2022_JP {
            Charset::Iso2022Jp
        } else if encoding == encoding_rs::WINDOWS_1252 {
            Charset::Cp1252
        } else if encoding == encoding_rs::WINDOWS_1254 {
            Charset::Iso8859_9
        } else if encoding == encoding_rs::WINDOWS_874 {
            Charset::Iso8859_11
        } else if encoding == encoding_rs::ISO_8859_2 {
            Charset::Iso8859_2
        } else if encoding == encoding_rs::ISO_8859_3 {
            Charset::Iso8859_3
        } else if encoding == encoding_rs::ISO_8859_4 {
            Charset::Iso8859_4
        } else if encoding == encoding_rs::ISO_8859_5 {
            Charset::Iso8859_5
        } else if encoding == encoding_rs::ISO_8859_6 {
            Charset::Iso8859_6
        } else if encoding == encoding_rs::ISO_8859_7 {
            Charset::Iso8859_7
        } else if encoding == encoding_rs::ISO_8859_8 || encoding == encoding_rs::ISO_8859_8_I {
            Charset::Iso8859_8
        } else if encoding == encoding_rs::ISO_8859_10 {
            Charset::Iso8859_10
        } else if encoding == encoding_rs::ISO_8859_13 {
            Charset::Iso8859_13
        } else if encoding == encoding_rs::ISO_8859_14 {
            Charset::Iso8859_14
        } else if encoding == encoding_rs::ISO_8859_15 {
            Charset::Iso8859_15
        } else if encoding == encoding_rs::ISO_8859_16 {
            Charset::Iso8859_16
        } else {
            return None;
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
            Charset::Iso8859_2 => "8859-2",
            Charset::Iso8859_3 => "8859-3",
            Charset::Iso8859_4 => "8859-4",
            Charset::Iso8859_5 => "8859-5",
            Charset::Iso8859_6 => "8859-6",
            Charset::Iso8859_7 => "8859-7",
            Charset::Iso8859_8 => "8859-8",
            Charset::Iso8859_9 => "8859-9",
            Charset::Iso8859_10 => "8859-10",
            Charset::Iso8859_11 => "8859-11",
            Charset::Iso8859_13 => "8859-13",
            Charset::Iso8859_14 => "8859-14",
            Charset::Iso8859_15 => "8859-15",
            Charset::Iso8859_16 => "8859-16",
            Charset::Gbk => "gbk",
            Charset::Gb18030 => "gb18030",
            Charset::Big5 => "big5",
            Charset::EucKr => "euc-kr",
            Charset::Koi8R => "koi8-r",
            Charset::Iso2022Jp => "jis-kanji",
        }
    }

    fn encoding(self) -> Option<&'static Encoding> {
        Some(match self {
            Charset::Ascii => return None,
            Charset::Utf8 => encoding_rs::UTF_8,
            Charset::Latin1 | Charset::Cp1252 => encoding_rs::WINDOWS_1252,
            Charset::Utf16Le => encoding_rs::UTF_16LE,
            Charset::Utf16Be => encoding_rs::UTF_16BE,
            Charset::ShiftJis => encoding_rs::SHIFT_JIS,
            Charset::EucJp => encoding_rs::EUC_JP,
            Charset::Iso8859_2 => encoding_rs::ISO_8859_2,
            Charset::Iso8859_3 => encoding_rs::ISO_8859_3,
            Charset::Iso8859_4 => encoding_rs::ISO_8859_4,
            Charset::Iso8859_5 => encoding_rs::ISO_8859_5,
            Charset::Iso8859_6 => encoding_rs::ISO_8859_6,
            Charset::Iso8859_7 => encoding_rs::ISO_8859_7,
            Charset::Iso8859_8 => encoding_rs::ISO_8859_8,
            Charset::Iso8859_9 => encoding_rs::WINDOWS_1254,
            Charset::Iso8859_10 => encoding_rs::ISO_8859_10,
            Charset::Iso8859_11 => encoding_rs::WINDOWS_874,
            Charset::Iso8859_13 => encoding_rs::ISO_8859_13,
            Charset::Iso8859_14 => encoding_rs::ISO_8859_14,
            Charset::Iso8859_15 => encoding_rs::ISO_8859_15,
            Charset::Iso8859_16 => encoding_rs::ISO_8859_16,
            Charset::Gbk => encoding_rs::GBK,
            Charset::Gb18030 => encoding_rs::GB18030,
            Charset::Big5 => encoding_rs::BIG5,
            Charset::EucKr => encoding_rs::EUC_KR,
            Charset::Koi8R => encoding_rs::KOI8_R,
            Charset::Iso2022Jp => encoding_rs::ISO_2022_JP,
        })
    }
}

pub fn decode(data: &[u8], charset: Charset) -> String {
    match charset {
        Charset::Ascii => {
            data.iter().map(|byte| if *byte < 0x80 { *byte as char } else { '\u{FFFD}' }).collect()
        }
        _ => {
            let encoding = charset.encoding().expect("non-ASCII charsets have a table");
            encoding.decode_without_bom_handling(data).0.into_owned()
        }
    }
}

pub fn encode(text: &str, charset: Charset) -> Vec<u8> {
    match charset {
        Charset::Ascii => {
            text.chars().map(|ch| if ch.is_ascii() { ch as u8 } else { b'?' }).collect()
        }
        // WHATWG gives UTF-16 the UTF-8 encoder; `tcs` must write code units.
        Charset::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        Charset::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        _ => {
            let encoding = charset.encoding().expect("non-ASCII charsets have a table");
            encoding.encode(text).0.into_owned()
        }
    }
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
        assert_eq!(encode("€", Charset::Latin1), vec![0x80]);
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
    fn japanese_kanji_round_trips_through_real_tables() {
        let kanji = "日本語";
        let sjis = encode(kanji, Charset::ShiftJis);
        assert_eq!(sjis, vec![0x93, 0xFA, 0x96, 0x7B, 0x8C, 0xEA]);
        assert_eq!(decode(&sjis, Charset::ShiftJis), kanji);
        let euc = encode(kanji, Charset::EucJp);
        assert_eq!(euc, vec![0xC6, 0xFC, 0xCB, 0xDC, 0xB8, 0xEC]);
        assert_eq!(decode(&euc, Charset::EucJp), kanji);
        let hiragana = "あいう";
        assert_eq!(decode(&encode(hiragana, Charset::ShiftJis), Charset::ShiftJis), hiragana);
        assert_eq!(decode(&encode(hiragana, Charset::EucJp), Charset::EucJp), hiragana);
        let katakana = "アイウ";
        assert_eq!(decode(&encode(katakana, Charset::ShiftJis), Charset::ShiftJis), katakana);
        assert_eq!(decode(&encode("ｱｲ", Charset::EucJp), Charset::EucJp), "ｱｲ");
    }

    #[test]
    fn cjk_and_cyrillic_codepages_round_trip() {
        for (charset, text) in [
            (Charset::Gbk, "中文"),
            (Charset::Gb18030, "中文"),
            (Charset::Big5, "中文"),
            (Charset::EucKr, "한국어"),
            (Charset::Koi8R, "Привет"),
            (Charset::Iso8859_2, "Žluťoučký"),
            (Charset::Iso2022Jp, "日本語"),
        ] {
            let encoded = encode(text, charset);
            assert_eq!(decode(&encoded, charset), text, "{charset:?}");
        }
        assert_eq!(encode("中文", Charset::Gbk), vec![0xD6, 0xD0, 0xCE, 0xC4]);
        assert_eq!(encode("中文", Charset::Big5), vec![0xA4, 0xA4, 0xA4, 0xE5]);
        assert_eq!(encode("한국어", Charset::EucKr), vec![0xC7, 0xD1, 0xB1, 0xB9, 0xBE, 0xEE]);
    }

    #[test]
    fn latin_and_other_iso_tables_round_trip() {
        for (charset, text) in [
            (Charset::Iso8859_3, "Ħello"),
            (Charset::Iso8859_4, "Ābols"),
            (Charset::Iso8859_5, "Привет"),
            (Charset::Iso8859_6, "مرحبا"),
            (Charset::Iso8859_7, "Ελλάδα"),
            (Charset::Iso8859_8, "שלום"),
            (Charset::Iso8859_9, "Türkçe"),
            (Charset::Iso8859_10, "Árbe"),
            (Charset::Iso8859_11, "ภาษาไทย"),
            (Charset::Iso8859_13, "Žąsis"),
            (Charset::Iso8859_14, "Ŵyst"),
            (Charset::Iso8859_15, "€uro"),
            (Charset::Iso8859_16, "Ștefan"),
        ] {
            let encoded = encode(text, charset);
            assert_eq!(decode(&encoded, charset), text, "{charset:?}");
        }
    }

    #[test]
    fn names_are_forgiving_and_unknowns_fail() {
        for (name, charset) in [
            ("UTF-8", Charset::Utf8),
            ("ISO-8859-1", Charset::Latin1),
            ("8859-1", Charset::Latin1),
            ("Shift_JIS", Charset::ShiftJis),
            ("ms-kanji", Charset::ShiftJis),
            ("ujis", Charset::EucJp),
            ("windows-1252", Charset::Cp1252),
            ("gb2312", Charset::Gbk),
            ("euc-k", Charset::EucKr),
            ("koi8", Charset::Koi8R),
            ("tis-620", Charset::Iso8859_11),
            ("jis-kanji", Charset::Iso2022Jp),
            ("iso-2022-jp", Charset::Iso2022Jp),
            ("unicode-be", Charset::Utf16Be),
            ("gb_2312-80", Charset::Gbk),
            ("x-sjis", Charset::ShiftJis),
            ("x-euc-jp", Charset::EucJp),
            ("l1", Charset::Cp1252),
        ] {
            assert_eq!(Charset::parse(name), Some(charset), "{name}");
        }
        assert_eq!(Charset::parse("nope"), None);
        assert_eq!(Charset::parse("8859-12"), None);
        assert_eq!(Charset::Utf16Le.name(), "utf16le");
        assert_eq!(Charset::Iso8859_15.name(), "8859-15");
    }
}
