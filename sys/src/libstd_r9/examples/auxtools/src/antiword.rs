//! `aux/antiword`: extract text from a legacy Word `.doc` stream without
//! the original converter.
//!
//! Word 6/95 stores text between `fcMin` and `fcMac`; Word 97 and later
//! store a piece table in the table stream, which this reader follows.
//! Anything unrecognised falls back to readable-string extraction.

use crate::mswordstrings;
use crate::olefs::OleFile;

/// Extract text from a `.doc` file or a raw Word stream.
pub fn extract(bytes: &[u8]) -> String {
    if bytes.starts_with(&crate::olefs::MAGIC)
        && let Ok(file) = OleFile::parse(bytes)
    {
        let word = find(&file, "WordDocument");
        if let Some(word) = word {
            let table_name = table_stream_name(word);
            let table = find(&file, table_name)
                .or_else(|| find(&file, "1Table"))
                .or_else(|| find(&file, "0Table"));
            if let Some(text) = extract_fib(word, table) {
                return text;
            }
            return mswordstrings::extract(word, 4).join("\n");
        }
    }
    if let Some(text) = extract_fib(bytes, None) {
        return text;
    }
    mswordstrings::extract(bytes, 4).join("\n")
}

fn find<'a>(file: &'a OleFile, name: &str) -> Option<&'a [u8]> {
    file.streams
        .iter()
        .find(|(path, _)| path.eq_ignore_ascii_case(name) || path.ends_with(&format!("/{name}")))
        .map(|(_, data)| data.as_slice())
}

fn table_stream_name(word: &[u8]) -> &'static str {
    let flags =
        word.get(0x0a..0x0c).map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]])).unwrap_or(0);
    if flags & 0x0200 != 0 { "1Table" } else { "0Table" }
}

/// Extract from a WordDocument stream, optionally with its table stream.
pub fn extract_fib(word: &[u8], table: Option<&[u8]>) -> Option<String> {
    if word.len() < 0x20 {
        return None;
    }
    let ident = u16::from_le_bytes([word[0], word[1]]);
    if ident != 0xa5ec {
        return None;
    }
    let nfib = u16::from_le_bytes([word[2], word[3]]);
    if nfib >= 0x00c1
        && let Some(table) = table
        && let Some(text) = piece_table(word, table)
    {
        return Some(text);
    }
    let fc_min = read_u32(word, 0x18)? as usize;
    let fc_mac = read_u32(word, 0x1c)? as usize;
    if fc_min < fc_mac && fc_mac <= word.len() {
        let text = decode_latin1(&word[fc_min..fc_mac]);
        return Some(clean(&text));
    }
    None
}

fn piece_table(word: &[u8], table: &[u8]) -> Option<String> {
    let fc_clx = read_u32(word, 0x01a2)? as usize;
    let lcb_clx = read_u32(word, 0x01a6)? as usize;
    if fc_clx.checked_add(lcb_clx)? > table.len() {
        return None;
    }
    let clx = &table[fc_clx..fc_clx + lcb_clx];
    let mut at = 0;
    while at < clx.len() {
        match clx[at] {
            0x01 => {
                let size = u16::from_le_bytes([*clx.get(at + 1)?, *clx.get(at + 2)?]) as usize;
                at = at.checked_add(3 + size)?;
            }
            0x02 => {
                let size = read_u32(clx, at + 1)? as usize;
                let plc = clx.get(at + 5..at + 5 + size)?;
                return parse_plcpcd(word, plc);
            }
            _ => return None,
        }
    }
    None
}

fn parse_plcpcd(word: &[u8], plc: &[u8]) -> Option<String> {
    if plc.len() < 4 {
        return None;
    }
    let count = (plc.len() - 4) / 12;
    let pcd_at = (count + 1) * 4;
    let mut out = String::new();
    for index in 0..count {
        let cp_start = read_u32(plc, index * 4)? as usize;
        let cp_end = read_u32(plc, (index + 1) * 4)? as usize;
        if cp_end < cp_start {
            return None;
        }
        let pcd = plc.get(pcd_at + index * 8..pcd_at + index * 8 + 8)?;
        let fc_raw = read_u32(pcd, 2)?;
        let compressed = (fc_raw & 0x4000_0000) != 0;
        let fc = (fc_raw & 0x3fff_ffff) as usize;
        let count = cp_end - cp_start;
        if compressed {
            let fc = fc / 2;
            let data = word.get(fc..fc + count)?;
            out.push_str(&decode_latin1(data));
        } else {
            let data = word.get(fc..fc + count * 2)?;
            let units: Vec<u16> = data
                .chunks_exact(2)
                .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
                .collect();
            out.push_str(&String::from_utf16_lossy(&units));
        }
    }
    Some(clean(&out))
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\r' => out.push('\n'),
            '\u{07}' => out.push('\t'),
            '\u{0c}' => out.push('\n'),
            '\t' | '\n' => out.push(ch),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    while out.ends_with('\n') {
        out.pop();
    }
    out
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy(text: &[u8]) -> Vec<u8> {
        let mut word = vec![0u8; 0x100];
        word[0..2].copy_from_slice(&0xa5ecu16.to_le_bytes());
        word[2..4].copy_from_slice(&0x0065u16.to_le_bytes());
        word[0x18..0x1c].copy_from_slice(&(0x100u32).to_le_bytes());
        word[0x1c..0x20].copy_from_slice(&((0x100 + text.len()) as u32).to_le_bytes());
        word.extend_from_slice(text);
        word
    }

    #[test]
    fn legacy_fib_text_is_extracted() {
        let stream = legacy(b"Hello\rWorld\r");
        let text = extract(&stream);
        assert_eq!(text, "Hello\nWorld");
        assert_eq!(extract_fib(&stream, None).as_deref(), Some("Hello\nWorld"));
    }

    #[test]
    fn word97_piece_table_is_followed() {
        let text = b"Hi there";
        let mut word = vec![0u8; 0x200];
        word[0..2].copy_from_slice(&0xa5ecu16.to_le_bytes());
        word[2..4].copy_from_slice(&0x00c1u16.to_le_bytes());
        word[0x0a..0x0c].copy_from_slice(&0x0200u16.to_le_bytes());
        let fc = 0x80u32;
        word[fc as usize..fc as usize + text.len()].copy_from_slice(text);
        word[0x01a2..0x01a6].copy_from_slice(&0u32.to_le_bytes());
        word[0x01a6..0x01aa].copy_from_slice(&21u32.to_le_bytes());
        let mut table = Vec::new();
        table.push(0x02);
        table.extend_from_slice(&16u32.to_le_bytes());
        table.extend_from_slice(&0u32.to_le_bytes());
        table.extend_from_slice(&(text.len() as u32).to_le_bytes());
        let mut pcd = vec![0u8; 8];
        let compressed = (fc * 2) | 0x4000_0000;
        pcd[2..6].copy_from_slice(&compressed.to_le_bytes());
        table.extend_from_slice(&pcd);
        let extracted = extract_fib(&word, Some(&table)).unwrap();
        assert_eq!(extracted, "Hi there");
    }

    #[test]
    fn unrecognised_input_falls_back_to_strings() {
        let text = extract(b"\x00Hello from a binary\x00");
        assert!(text.contains("Hello from a binary"));
    }

    #[test]
    fn control_characters_are_cleaned() {
        assert_eq!(clean("a\rb\u{07}c\u{0c}d\u{01}"), "a\nb\tc\nd");
    }
}
