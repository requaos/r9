//! Small shared helpers: byte access, word parsing and error text.

use std::io::{self, Write};

/// Read a whole file, mapping the error to the shape the tools print.
pub fn read_file(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{path}: {e}"))
}

/// Write a whole file.
pub fn write_file(path: &str, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{path}: {e}"))
}

/// The file name without its directories.
pub fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

fn hexval(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

pub fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn be64(b: &[u8], at: usize) -> u64 {
    let mut w = [0u8; 8];
    w.copy_from_slice(&b[at..at + 8]);
    u64::from_be_bytes(w)
}

pub fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn le64(b: &[u8], at: usize) -> u64 {
    let mut w = [0u8; 8];
    w.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(w)
}

/// Parse a decimal or `0x` number.
pub fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(rest, 16).ok()
    } else {
        text.parse().ok()
    }
}

/// The C-style printable form of a byte.
pub fn printable(b: u8) -> char {
    if (0x20..0x7f).contains(&b) { b as char } else { '.' }
}

/// words of a shell-like line: single and double quotes, backslash escapes.
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut starts = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(n) = chars.next() {
                        word.push(n);
                    }
                } else {
                    word.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    starts = true;
                }
                '\\' => {
                    if let Some(n) = chars.next() {
                        word.push(n);
                        starts = true;
                    }
                }
                c if c.is_whitespace() => {
                    if starts {
                        out.push(std::mem::take(&mut word));
                        starts = false;
                    }
                }
                _ => {
                    word.push(c);
                    starts = true;
                }
            },
        }
    }
    if starts {
        out.push(word);
    }
    out
}

/// Emit an error line in the `tool: message` shape.
pub fn error(err: &mut dyn Write, tool: &str, message: &str) {
    let _ = writeln!(err, "{tool}: {message}");
}

/// Parse a hex string into bytes (`"deadbeef"`).
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        out.push(hexval(bytes[i])? << 4 | hexval(bytes[i + 1])?);
        i += 2;
    }
    Some(out)
}

pub fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Read all of a reader into a string, with the tool's error prefix.
pub fn read_stdin() -> Result<String, String> {
    let mut text = String::new();
    io::stdin().read_line(&mut text).map_err(|e| e.to_string())?;
    Ok(text)
}
