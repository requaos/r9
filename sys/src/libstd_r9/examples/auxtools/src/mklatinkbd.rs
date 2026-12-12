//! `aux/mklatinkbd`: turn `/lib/keyboard` compose sequences into a table.

use std::collections::BTreeMap;

/// A compose table: two-character sequences to runes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposeTable {
    /// Sequences, sorted.
    pub entries: BTreeMap<String, char>,
}

impl ComposeTable {
    /// Parse a `/lib/keyboard` file.
    pub fn parse(text: &str) -> Self {
        let mut table = Self::default();
        for line in text.lines() {
            let line = line.trim_end();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.len() < 6 {
                continue;
            }
            let Ok(code) = u32::from_str_radix(line[..4].trim(), 16) else {
                continue;
            };
            let Some(ch) = char::from_u32(code) else {
                continue;
            };
            if !line[4..].starts_with("  ") {
                continue;
            }
            for token in line[6..].split_whitespace() {
                let length = token.chars().count();
                if (2..=3).contains(&length) {
                    table.entries.entry(token.to_owned()).or_insert(ch);
                }
            }
        }
        table
    }

    /// Render a C initialiser, sorted by sequence.
    pub fn to_c(&self) -> String {
        let mut out = String::from("/* generated from /lib/keyboard */\n");
        for (sequence, ch) in &self.entries {
            out.push_str(&format!(
                "{{ \"{}\", 0x{:04X} }},\n",
                sequence.escape_default(),
                *ch as u32
            ));
        }
        out
    }

    /// Render the numeric form `mklatinkbd -r` prints.
    pub fn to_numbers(&self) -> String {
        let mut out = String::new();
        for (sequence, ch) in &self.entries {
            let numbers: Vec<String> = sequence.chars().map(|ch| (ch as u32).to_string()).collect();
            out.push_str(&format!("{} {}\n", numbers.join(" "), *ch as u32));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYBOARD: &str = "\
# comment
00AE  Or rO       ® registered trade mark sign
00E9  'e           é acute e
00C6  AE           Æ ligature
";

    #[test]
    fn sequences_are_indexed() {
        let table = ComposeTable::parse(KEYBOARD);
        assert_eq!(table.entries["Or"], '®');
        assert_eq!(table.entries["rO"], '®');
        assert_eq!(table.entries["'e"], 'é');
        assert_eq!(table.entries["AE"], 'Æ');
        assert_eq!(table.entries.len(), 4);
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let table = ComposeTable::parse("nope\n00XZ  Or\n00FF bad\n");
        assert!(table.entries.is_empty());
    }

    #[test]
    fn renderings_are_stable() {
        let table = ComposeTable::parse(KEYBOARD);
        let c = table.to_c();
        assert!(c.contains("0x00AE"));
        assert!(c.contains("\"Or\""));
        let numbers = table.to_numbers();
        assert!(numbers.contains("79 114 174"));
    }
}
