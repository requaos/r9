//! Word play: `ana` (anagram finder), `festoon` (bureaucratic memo
//! generator) and `blabs` (Markov text generator).

use crate::rng::Rng;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct WordList {
    words: Vec<String>,
}

impl WordList {
    pub fn parse(text: &str) -> Self {
        let mut words: Vec<String> = text
            .lines()
            .flat_map(|line| line.split_whitespace())
            .map(clean_word)
            .filter(|word| word.len() > 1)
            .collect();
        words.sort();
        words.dedup();
        Self { words }
    }

    pub fn words(&self) -> &[String] {
        &self.words
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

fn clean_word(word: &str) -> String {
    word.chars()
        .filter(|ch| ch.is_ascii_alphabetic() || *ch == '\'')
        .collect::<String>()
        .to_ascii_lowercase()
}

pub fn letter_key(word: &str) -> String {
    let mut letters: Vec<char> = word
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    letters.sort_unstable();
    letters.into_iter().collect()
}

/// Every dictionary word that is a permutation of `letters`.
pub fn anagrams(letters: &str, list: &WordList) -> Vec<String> {
    let key = letter_key(letters);
    list.words.iter().filter(|word| letter_key(word) == key).cloned().collect()
}

/// Every multi-word phrase that uses exactly the supplied letters,
/// shortest phrase first.
pub fn phrases(letters: &str, list: &WordList, max_words: usize) -> Vec<String> {
    let mut counts = [0u8; 26];
    for ch in letters.chars().filter(|ch| ch.is_ascii_alphabetic()) {
        counts[(ch.to_ascii_lowercase() as u8 - b'a') as usize] += 1;
    }
    let total: u8 = counts.iter().sum();
    let mut candidates: Vec<(String, [u8; 26], u8)> = Vec::new();
    for word in &list.words {
        let mut word_counts = [0u8; 26];
        let mut fits = true;
        for ch in word.chars().filter(|ch| ch.is_ascii_alphabetic()) {
            let index = (ch.to_ascii_lowercase() as u8 - b'a') as usize;
            word_counts[index] += 1;
            if word_counts[index] > counts[index] {
                fits = false;
                break;
            }
        }
        let size: u8 = word_counts.iter().sum();
        if fits && size > 0 && size <= total {
            candidates.push((word.clone(), word_counts, size));
        }
    }
    candidates.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let mut results = Vec::new();
    let mut used: Vec<String> = Vec::new();
    search_phrases(&counts, &candidates, max_words.max(1), &mut used, &mut results);
    results.sort_by(|a, b| a.split_whitespace().count().cmp(&b.split_whitespace().count()).then_with(|| a.cmp(b)));
    results.dedup();
    results.truncate(64);
    results
}

fn search_phrases(
    remaining: &[u8; 26],
    candidates: &[(String, [u8; 26], u8)],
    max_words: usize,
    used: &mut Vec<String>,
    results: &mut Vec<String>,
) {
    if results.len() >= 64 {
        return;
    }
    if remaining.iter().all(|count| *count == 0) {
        results.push(used.join(" "));
        return;
    }
    if used.len() >= max_words {
        return;
    }
    for (word, counts, _) in candidates {
        if used.last().is_some_and(|last| word <= last) {
            continue;
        }
        if (0..26).any(|i| counts[i] > remaining[i]) {
            continue;
        }
        let mut next = *remaining;
        for i in 0..26 {
            next[i] -= counts[i];
        }
        used.push(word.clone());
        search_phrases(&next, candidates, max_words, used, results);
        used.pop();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoStyle {
    Directive,
    Findings,
    Requisition,
}

#[derive(Clone, Debug)]
pub struct Festoon {
    rng: Rng,
}

const OPENERS: &[&str] = &[
    "Pursuant to the standing arrangements of this office",
    "In accordance with the applicable procedures",
    "Further to the preliminary memorandum of record",
    "Notwithstanding the prior disposition of this matter",
    "Consistent with established administrative practice",
    "In the light of the review conducted by the responsible unit",
];

const ACTIONS: &[&str] = &[
    "the undersigned has caused the relevant forms to be circulated",
    "a preliminary assessment has been entered in the register",
    "the matter has been referred to the appropriate subcommittee",
    "the schedule of requirements has been amended accordingly",
    "the file has been annotated for future reference",
    "an interim determination has been recorded",
];

const CLOSERS: &[&str] = &[
    "No further action is contemplated at this time",
    "Recipients are requested to note the above",
    "Any queries should be directed to the coordinating office",
    "This memorandum supersedes earlier informal advice",
    "The position will be reviewed at the next opportunity",
    "Please retain this memorandum with the associated papers",
];

impl Festoon {
    pub fn new(seed: u64) -> Self {
        Self { rng: Rng::new(seed) }
    }

    pub fn memo(&mut self, subject: &str, style: MemoStyle) -> String {
        let heading = match style {
            MemoStyle::Directive => "DIRECTIVE",
            MemoStyle::Findings => "STATEMENT OF FINDINGS",
            MemoStyle::Requisition => "REQUISITION",
        };
        let mut out = String::new();
        out.push_str("MEMORANDUM\n\n");
        out.push_str("TO:\t\tAll concerned\n");
        out.push_str("FROM:\t\tThe Coordinating Office\n");
        out.push_str("DATE:\t\t12 December 2026\n");
        out.push_str(&format!("SUBJECT:\t{subject}\n\n"));
        out.push_str(&format!("{}\n\n", heading));
        let paragraphs = 2 + self.rng.below(2) as usize;
        for _ in 0..paragraphs {
            let opener = OPENERS[self.rng.below(OPENERS.len() as u32) as usize];
            let action = ACTIONS[self.rng.below(ACTIONS.len() as u32) as usize];
            let closer = CLOSERS[self.rng.below(CLOSERS.len() as u32) as usize];
            out.push_str(&format!("{opener}, {action}. {closer}.\n\n"));
        }
        out.push_str("Signed for and on behalf of the Coordinating Office\n");
        out
    }
}

#[derive(Clone, Debug)]
pub struct Markov {
    order: usize,
    chains: BTreeMap<Vec<String>, Vec<String>>,
    starts: Vec<Vec<String>>,
}

impl Markov {
    pub fn train(text: &str, order: usize) -> Self {
        let order = order.max(1);
        let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
        let mut chains: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
        let mut starts = Vec::new();
        if words.len() > order {
            for window in words.windows(order + 1) {
                let key = window[..order].to_vec();
                let value = window[order].clone();
                chains.entry(key).or_default().push(value);
            }
            for window in words.windows(order) {
                starts.push(window.to_vec());
            }
        }
        Self { order, chains, starts }
    }

    pub fn generate(&self, seed: u64, max_words: usize) -> String {
        if self.starts.is_empty() {
            return String::new();
        }
        let mut rng = Rng::new(seed);
        let mut words = self.starts[rng.below(self.starts.len() as u32) as usize].clone();
        while words.len() < max_words.max(1) {
            let key: Vec<String> = words[words.len() - self.order..].to_vec();
            let Some(suffixes) = self.chains.get(&key) else { break };
            let next = &suffixes[rng.below(suffixes.len() as u32) as usize];
            words.push(next.clone());
        }
        words.join(" ")
    }

    pub fn order(&self) -> usize {
        self.order
    }

    pub fn transitions(&self) -> usize {
        self.chains.values().map(Vec::len).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::{Festoon, Markov, MemoStyle, WordList, anagrams, letter_key, phrases};

    const DICT: &str = "act cat tac evil live veil vile stop tops pots spot\n\
a an at bat tab tan ant net ten";

    #[test]
    fn anagrams_are_exact_letter_permutations() {
        let list = WordList::parse(DICT);
        assert_eq!(anagrams("cat", &list), vec!["act", "cat", "tac"]);
        assert_eq!(anagrams("evil", &list), vec!["evil", "live", "veil", "vile"]);
        assert!(anagrams("zzz", &list).is_empty());
        assert_eq!(letter_key("Evil!"), "eilv");
    }

    #[test]
    fn phrases_use_exactly_the_supplied_letters() {
        let list = WordList::parse(DICT);
        let found = phrases("cat", &list, 2);
        assert!(found.iter().any(|phrase| phrase == "act"));
        for phrase in &found {
            assert_eq!(letter_key(phrase), "act");
        }
    }

    #[test]
    fn festoon_is_deterministic_and_well_formed() {
        let mut a = Festoon::new(4);
        let mut b = Festoon::new(4);
        let first = a.memo("Paper clips", MemoStyle::Directive);
        let second = b.memo("Paper clips", MemoStyle::Directive);
        assert_eq!(first, second);
        assert!(first.contains("MEMORANDUM"));
        assert!(first.contains("SUBJECT:\tPaper clips"));
        assert!(first.contains("DIRECTIVE"));
        assert!(first.matches("Pursuant").count() <= 1);
        assert!(!first.contains("{}"));
        let mut c = Festoon::new(4);
        assert!(c.memo("Other", MemoStyle::Requisition).contains("REQUISITION"));
    }

    #[test]
    fn markov_output_stays_in_the_training_vocabulary() {
        let text = "the quick brown fox jumps over the lazy dog the quick red fox runs";
        let model = Markov::train(text, 2);
        assert_eq!(model.order(), 2);
        assert!(model.transitions() > 0);
        let first = model.generate(9, 12);
        let second = model.generate(9, 12);
        assert_eq!(first, second);
        assert!(!first.is_empty());
        for word in first.split_whitespace() {
            assert!(text.split_whitespace().any(|source| source == word));
        }
        assert!(Markov::train("", 1).generate(1, 5).is_empty());
    }
}
