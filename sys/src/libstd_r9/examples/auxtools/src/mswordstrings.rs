//! `aux/mswordstrings`: extract readable strings from a Word binary or
//! any other legacy document.

use std::collections::BTreeSet;

/// Extract ASCII and UTF-16LE runs of at least `minimum` characters.
pub fn extract(bytes: &[u8], minimum: usize) -> Vec<String> {
    let minimum = minimum.max(1);
    let mut out = BTreeSet::new();
    let mut run = String::new();
    for &byte in bytes {
        if (0x20..=0x7e).contains(&byte) {
            run.push(byte as char);
        } else {
            if run.chars().count() >= minimum {
                out.insert(std::mem::take(&mut run));
            }
            run.clear();
        }
    }
    if run.chars().count() >= minimum {
        out.insert(run);
    }
    for offset in 0..2 {
        let mut run = String::new();
        let mut at = offset;
        while at + 1 < bytes.len() {
            let code = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
            at += 2;
            match char::from_u32(u32::from(code)) {
                Some(ch) if is_text(ch) => run.push(ch),
                _ => {
                    if run.chars().count() >= minimum && !run.is_ascii() {
                        out.insert(std::mem::take(&mut run));
                    }
                    run.clear();
                }
            }
        }
        if run.chars().count() >= minimum && !run.is_ascii() {
            out.insert(run);
        }
    }
    out.into_iter().collect()
}

fn is_text(ch: char) -> bool {
    !ch.is_control()
        && (ch.is_alphanumeric()
            || ch.is_whitespace()
            || ch.is_ascii_punctuation()
            || ('\u{a0}'..='\u{024f}').contains(&ch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_runs_are_extracted() {
        let strings = extract(b"\x00\x01Hello, world!\x00\x02second\x00", 3);
        assert!(strings.contains(&String::from("Hello, world!")));
        assert!(strings.contains(&String::from("second")));
        assert!(!strings.contains(&String::from("He")));
    }

    #[test]
    fn utf16_runs_are_extracted() {
        let mut bytes = Vec::new();
        for unit in "héllo wörld".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
        let strings = extract(&bytes, 3);
        assert!(strings.iter().any(|string| string == "héllo wörld"));
    }

    #[test]
    fn short_runs_and_binary_are_ignored() {
        assert!(extract(b"\x00\x01\x02\x03", 2).is_empty());
        assert!(extract(b"a\x00b\x00\x00", 3).is_empty());
    }
}
