//! `spell` and `dict`: tokenisation, affix stripping, dictionary lookup,
//! prefix search and edit-distance suggestions.

use std::collections::BTreeSet;

#[derive(Clone, Debug, Default)]
pub struct Spell {
    words: BTreeSet<String>,
}

impl Spell {
    pub fn new(dictionary: &str) -> Self {
        let mut words = BTreeSet::new();
        for line in dictionary.lines() {
            for word in tokenize(line) {
                words.insert(word);
            }
        }
        Self { words }
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn contains(&self, word: &str) -> bool {
        self.words.contains(&word.to_ascii_lowercase())
    }

    /// Exact dictionary word or one recoverable by a common affix.
    pub fn check(&self, word: &str) -> bool {
        let word = word.to_ascii_lowercase();
        if word.is_empty() {
            return true;
        }
        if self.words.contains(&word) {
            return true;
        }
        for candidate in stems(&word) {
            if candidate.len() >= 2 && self.words.contains(&candidate) {
                return true;
            }
        }
        false
    }

    pub fn misspellings(&self, text: &str) -> Vec<String> {
        tokenize(text).into_iter().filter(|word| !self.check(word)).collect()
    }

    pub fn suggestions(&self, word: &str) -> Vec<String> {
        let word = word.to_ascii_lowercase();
        let mut matches: Vec<(usize, String)> = self
            .words
            .iter()
            .map(|candidate| (edit_distance(&word, candidate), candidate.clone()))
            .filter(|(distance, _)| *distance <= 2)
            .collect();
        matches.sort();
        matches.truncate(5);
        matches.into_iter().map(|(_, candidate)| candidate).collect()
    }
}

pub fn tokenize(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_alphabetic() || ch == '\'' {
            current.extend(ch.to_lowercase());
        } else if !current.is_empty() {
            let trimmed = current.trim_matches('\'').to_string();
            if !trimmed.is_empty() {
                words.push(trimmed);
            }
            current.clear();
        }
    }
    let trimmed = current.trim_matches('\'').to_string();
    if !trimmed.is_empty() {
        words.push(trimmed);
    }
    words
}

fn stems(word: &str) -> Vec<String> {
    let mut out = Vec::new();
    let push = |out: &mut Vec<String>, value: &str| {
        if !value.is_empty() {
            out.push(value.to_string());
        }
    };
    if let Some(base) = word.strip_suffix("'s") {
        push(&mut out, base);
    }
    for suffix in ["ness", "ment", "tion", "sion", "ity", "ive", "ous", "ful", "less", "ly", "er", "est"] {
        if let Some(base) = word.strip_suffix(suffix) {
            push(&mut out, base);
            push(&mut out, &format!("{base}e"));
            if let Some(short) = base.strip_suffix('i') {
                push(&mut out, &format!("{short}y"));
            }
        }
    }
    if let Some(base) = word.strip_suffix("ing") {
        push(&mut out, base);
        push(&mut out, &format!("{base}e"));
        if let Some(short) = base.strip_suffix(base.chars().last().unwrap_or(' ')) {
            push(&mut out, short);
        }
    }
    if let Some(base) = word.strip_suffix("ed") {
        push(&mut out, base);
        push(&mut out, &format!("{base}e"));
        if let Some(short) = base.strip_suffix(base.chars().last().unwrap_or(' ')) {
            push(&mut out, short);
        }
    }
    if let Some(base) = word.strip_suffix("es") {
        push(&mut out, base);
        push(&mut out, &format!("{base}e"));
    }
    if let Some(base) = word.strip_suffix('s') {
        push(&mut out, base);
    }
    if let Some(base) = word.strip_suffix('d') {
        push(&mut out, base);
    }
    if let Some(base) = word.strip_suffix('e') {
        push(&mut out, base);
    }
    out
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = (previous[j + 1] + 1).min(current[j] + 1).min(substitution);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub word: String,
    pub definition: String,
}

#[derive(Clone, Debug, Default)]
pub struct Dict {
    pub entries: Vec<Entry>,
}

impl Dict {
    pub fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        let mut paragraphs: Vec<Vec<&str>> = Vec::new();
        let mut current = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                if !current.is_empty() {
                    paragraphs.push(std::mem::take(&mut current));
                }
            } else {
                current.push(line);
            }
        }
        if !current.is_empty() {
            paragraphs.push(current);
        }
        for paragraph in paragraphs {
            let first = paragraph[0].trim();
            if let Some((word, definition)) = first.split_once('\t') {
                entries.push(Entry { word: word.trim().to_string(), definition: definition.trim().to_string() });
                continue;
            }
            let mut fields = first.splitn(2, char::is_whitespace);
            let word = fields.next().unwrap_or("").trim().to_string();
            if word.is_empty() {
                continue;
            }
            let mut definition = fields.next().unwrap_or("").trim().to_string();
            for line in &paragraph[1..] {
                if !definition.is_empty() {
                    definition.push(' ');
                }
                definition.push_str(line.trim());
            }
            entries.push(Entry { word, definition });
        }
        Self { entries }
    }

    pub fn lookup(&self, word: &str) -> Option<&Entry> {
        let word = word.to_ascii_lowercase();
        self.entries.iter().find(|entry| entry.word.to_ascii_lowercase() == word)
    }

    pub fn prefix(&self, prefix: &str) -> Vec<&Entry> {
        let prefix = prefix.to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|entry| entry.word.to_ascii_lowercase().starts_with(&prefix))
            .collect()
    }

    pub fn search(&self, needle: &str) -> Vec<&Entry> {
        let needle = needle.to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                entry.word.to_ascii_lowercase().contains(&needle)
                    || entry.definition.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{Dict, Spell, edit_distance, tokenize};

    const DICT: &str = "cat\nrun\nmake\nquick\nhappy\nwalk\ncare\nuse\nbeauty\n";

    #[test]
    fn tokenizer_keeps_apostrophes_and_lowercases() {
        assert_eq!(tokenize("The cat's whiskers, quickly!"), vec!["the", "cat's", "whiskers", "quickly"]);
        assert!(tokenize("---").is_empty());
    }

    #[test]
    fn affixes_are_stripped_to_dictionary_stems() {
        let spell = Spell::new(DICT);
        for word in ["cat", "cats", "running", "makes", "quickly", "happiness", "walked", "careful", "useful"] {
            assert!(spell.check(word), "{word}");
        }
        assert!(!spell.check("zzqx"));
        assert_eq!(spell.misspellings("the cat zzqx runs"), vec!["the", "zzqx"]);
    }

    #[test]
    fn suggestions_are_close_words() {
        let spell = Spell::new(DICT);
        let suggestions = spell.suggestions("catt");
        assert!(suggestions.contains(&"cat".to_string()));
        assert!(suggestions.len() <= 5);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
    }

    #[test]
    fn dictionary_parses_paragraphs_and_tab_entries() {
        let text = "cat\nA small domesticated animal.\n\nrun\tTo move quickly.\n\nmake\nTo create.\n";
        let dict = Dict::parse(text);
        assert_eq!(dict.len(), 3);
        assert_eq!(dict.lookup("CAT").unwrap().definition, "A small domesticated animal.");
        assert_eq!(dict.lookup("run").unwrap().definition, "To move quickly.");
        assert_eq!(dict.prefix("ma").len(), 1);
        assert_eq!(dict.search("quickly").len(), 1);
    }
}
