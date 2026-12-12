//! `upas/bayes`, `addhash` and `msgtok`: tokenising and Bayesian spam
//! scoring, with the database in a plain text file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use mail_parser::MimeHeaders;

/// Whether a message is spam or ham.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Unsolicited bulk mail.
    Spam,
    /// Wanted mail.
    Ham,
}

impl Class {
    /// Parse `spam` or `ham`.
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "spam" | "s" | "bad" => Some(Self::Spam),
            "ham" | "h" | "good" => Some(Self::Ham),
            _ => None,
        }
    }

    /// The class name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Spam => "spam",
            Self::Ham => "ham",
        }
    }
}

/// Tokenise free text: runs of letters and digits, lowercased, bounded in
/// length.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            push_token(&mut out, &mut current);
        }
    }
    if !current.is_empty() {
        push_token(&mut out, &mut current);
    }
    out
}

fn push_token(out: &mut Vec<String>, current: &mut String) {
    let token = std::mem::take(current);
    if (1..=40).contains(&token.chars().count()) && !token.chars().all(|ch| ch.is_ascii_digit()) {
        out.push(token);
    }
}

/// Tokenise an RFC 5322 message, tagging headers so the classifier can
/// weigh them separately.
pub fn tokenize_message(raw: &[u8]) -> Vec<String> {
    let Some(message) = crate::mail::parse(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(subject) = message.subject() {
        out.extend(tokenize(subject).into_iter().map(|token| format!("s:{token}")));
    }
    if let Some(from) = message.from() {
        let from = crate::mail::address_text(from);
        out.extend(tokenize(&from).into_iter().map(|token| format!("f:{token}")));
    }
    if let Some(body) = message.body_text(0) {
        out.extend(tokenize(&body));
    }
    out
}

/// A Bayesian token database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BayesDb {
    /// Token counts in spam.
    pub spam: BTreeMap<String, u32>,
    /// Token counts in ham.
    pub ham: BTreeMap<String, u32>,
    /// Spam training messages.
    pub spam_messages: u32,
    /// Ham training messages.
    pub ham_messages: u32,
}

impl BayesDb {
    /// An empty database.
    pub fn new() -> Self {
        Self::default()
    }

    /// Train one message's tokens.
    pub fn train(&mut self, class: Class, tokens: &[String]) {
        match class {
            Class::Spam => {
                self.spam_messages = self.spam_messages.saturating_add(1);
                for token in unique_tokens(tokens) {
                    *self.spam.entry(token).or_insert(0) += 1;
                }
            }
            Class::Ham => {
                self.ham_messages = self.ham_messages.saturating_add(1);
                for token in unique_tokens(tokens) {
                    *self.ham.entry(token).or_insert(0) += 1;
                }
            }
        }
    }

    /// Train a raw message.
    pub fn train_message(&mut self, class: Class, raw: &[u8]) {
        self.train(class, &tokenize_message(raw));
    }

    /// The per-token spam probability, smoothed toward 0.5.
    pub fn probability(&self, token: &str) -> f64 {
        let spam = f64::from(*self.spam.get(token).unwrap_or(&0));
        let ham = f64::from(*self.ham.get(token).unwrap_or(&0));
        if spam == 0.0 && ham == 0.0 {
            return 0.5;
        }
        let spam_ratio = spam / f64::from(self.spam_messages.max(1));
        let ham_ratio = ham / f64::from(self.ham_messages.max(1));
        ((spam_ratio + 0.005) / (spam_ratio + ham_ratio + 0.01)).clamp(0.01, 0.99)
    }

    /// The combined spam probability of a message's tokens.
    pub fn score(&self, tokens: &[String]) -> f64 {
        let mut best: Vec<(f64, String)> = unique_tokens(tokens)
            .into_iter()
            .map(|token| (self.probability(&token), token))
            .filter(|(probability, _)| (*probability - 0.5).abs() > 0.01)
            .collect();
        best.sort_by(|a, b| {
            (b.0 - 0.5).abs().partial_cmp(&(a.0 - 0.5).abs()).unwrap_or(std::cmp::Ordering::Equal)
        });
        let selected: Vec<f64> =
            best.iter().take(15).map(|(probability, _)| *probability).collect();
        if selected.is_empty() {
            return 0.5;
        }
        let log_odds: f64 =
            selected.iter().map(|probability| (probability / (1.0 - probability)).ln()).sum();
        1.0 / (1.0 + (-log_odds).exp())
    }

    /// Score and classify: true when the message looks like spam.
    pub fn is_spam(&self, tokens: &[String]) -> bool {
        self.score(tokens) >= 0.9
    }

    /// Serialise the database.
    pub fn to_text(&self) -> String {
        let mut out =
            format!("# r9 bayes v1 spam={} ham={}\n", self.spam_messages, self.ham_messages);
        for (token, count) in &self.spam {
            out.push_str(&format!("S\t{count}\t{token}\n"));
        }
        for (token, count) in &self.ham {
            out.push_str(&format!("H\t{count}\t{token}\n"));
        }
        out
    }

    /// Parse a database; malformed lines are skipped.
    pub fn from_text(text: &str) -> Self {
        let mut db = Self::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("# r9 bayes v1 ") {
                for field in rest.split_whitespace() {
                    if let Some(value) = field.strip_prefix("spam=") {
                        db.spam_messages = value.parse().unwrap_or(0);
                    } else if let Some(value) = field.strip_prefix("ham=") {
                        db.ham_messages = value.parse().unwrap_or(0);
                    }
                }
                continue;
            }
            let mut fields = line.splitn(3, '\t');
            let (Some(class), Some(count), Some(token)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let Ok(count) = count.parse::<u32>() else {
                continue;
            };
            match class {
                "S" => {
                    db.spam.insert(token.to_owned(), count);
                }
                "H" => {
                    db.ham.insert(token.to_owned(), count);
                }
                _ => {}
            }
        }
        db
    }

    /// Read a database from a file.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        Ok(Self::from_text(&fs::read_to_string(path)?))
    }

    /// Write a database to a file atomically.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let temp = path.with_extension("tmp");
        fs::write(&temp, self.to_text())?;
        fs::rename(temp, path)
    }

    /// The number of distinct tokens.
    pub fn tokens(&self) -> usize {
        self.spam.len().max(self.ham.len())
    }
}

fn unique_tokens(tokens: &[String]) -> BTreeSet<String> {
    tokens.iter().cloned().collect()
}

/// The result of `scanmail`'s heuristics.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanResult {
    /// A 0..1 spam likelihood.
    pub score: f64,
    /// Why the message scored as it did.
    pub reasons: Vec<String>,
}

impl ScanResult {
    /// Whether the score crosses the usual quarantine threshold.
    pub fn is_spam(&self) -> bool {
        self.score >= 0.7
    }
}

/// Score a message with header and content heuristics, optionally blending
/// a Bayesian database.
pub fn scan(raw: &[u8], bayes: Option<&BayesDb>) -> ScanResult {
    let message = crate::mail::parse(raw);
    let mut score: f64 = 0.0;
    let mut reasons = Vec::new();
    let subject = message.as_ref().and_then(|message| message.subject()).unwrap_or_default();
    let body = message
        .as_ref()
        .and_then(|message| message.body_text(0))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let lower_subject = subject.to_ascii_lowercase();
    let suspicious = [
        "viagra",
        "cialis",
        "lottery",
        "winner",
        "prize",
        "free money",
        "act now",
        "limited offer",
        "click here",
        "unsubscribe",
        "pharmacy",
        "casino",
        "bitcoin",
    ];
    for word in suspicious {
        if lower_subject.contains(word) || body.contains(word) {
            score += 0.12;
            reasons.push(format!("suspicious phrase: {word}"));
        }
    }
    if !subject.is_empty() {
        let letters: Vec<char> = subject.chars().filter(|ch| ch.is_alphabetic()).collect();
        if letters.len() >= 8 {
            let upper = letters.iter().filter(|ch| ch.is_uppercase()).count();
            if upper * 2 > letters.len() {
                score += 0.15;
                reasons.push(String::from("mostly upper-case subject"));
            }
        }
    }
    let header_present =
        |name: &str| message.as_ref().is_some_and(|message| message.header(name).is_some());
    if !header_present("Date") {
        score += 0.05;
        reasons.push(String::from("missing Date"));
    }
    if !header_present("Message-ID") {
        score += 0.05;
        reasons.push(String::from("missing Message-ID"));
    }
    if !header_present("From") {
        score += 0.2;
        reasons.push(String::from("missing From"));
    }
    if let Some(message) = &message {
        for part in message.attachments() {
            if let Some(extension) = part.attachment_name().and_then(extension_of_name)
                && matches!(extension.as_str(), "exe" | "scr" | "bat" | "cmd" | "pif")
            {
                score += 0.3;
                reasons.push(format!("executable attachment: .{extension}"));
            }
        }
    }
    if let Some(db) = bayes {
        let bayes_score = db.score(&tokenize_message(raw));
        score = score.max(bayes_score);
        reasons.push(format!("bayes {bayes_score:.3}"));
    }
    ScanResult { score: score.clamp(0.0, 1.0), reasons }
}

fn extension_of_name(name: &str) -> Option<String> {
    name.to_ascii_lowercase().rsplit_once('.').map(|(_, extension)| extension.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPAM: &[u8] =
        b"From: winner@spam.example\r\nSubject: BUY CHEAP VIAGRA NOW\r\n\r\nWinner prize casino free money click here\r\n";
    const HAM: &[u8] =
        b"From: alice@example.com\r\nSubject: project meeting agenda\r\nDate: Mon, 2 Jan 2006 15:04:05 -0700\r\nMessage-ID: <x@y>\r\n\r\nLet us review the project agenda and the budget for next week.\r\n";

    #[test]
    fn tokens_are_lowercase_words_and_header_tagged() {
        let tokens = tokenize("Hello, WORLD 123 ok!");
        assert_eq!(tokens, vec!["hello", "world", "ok"]);
        let tagged = tokenize_message(HAM);
        assert!(tagged.iter().any(|token| token == "s:project"));
        assert!(tagged.iter().any(|token| token == "s:meeting"));
        assert!(tagged.iter().any(|token| token == "f:alice"));
        assert!(tagged.iter().any(|token| token == "agenda"));
    }

    #[test]
    fn bayes_separates_spam_from_ham() {
        let mut db = BayesDb::new();
        for _ in 0..5 {
            db.train_message(Class::Spam, SPAM);
            db.train_message(Class::Ham, HAM);
        }
        let spam_score = db.score(&tokenize_message(SPAM));
        let ham_score = db.score(&tokenize_message(HAM));
        assert!(spam_score > 0.95, "spam {spam_score}");
        assert!(ham_score < 0.05, "ham {ham_score}");
        assert!(db.is_spam(&tokenize_message(SPAM)));
        assert!(!db.is_spam(&tokenize_message(HAM)));
        assert_eq!(db.probability("never-seen"), 0.5);
    }

    #[test]
    fn database_round_trips() {
        let mut db = BayesDb::new();
        db.train(Class::Spam, &tokenize("one two two"));
        db.train(Class::Ham, &tokenize("two three"));
        let text = db.to_text();
        let parsed = BayesDb::from_text(&text);
        assert_eq!(parsed, db);
        assert_eq!(parsed.spam_messages, 1);
        assert_eq!(parsed.ham_messages, 1);
        assert_eq!(parsed.spam.get("two"), Some(&1));
        assert_eq!(parsed.ham.get("three"), Some(&1));
        assert!(BayesDb::from_text("garbage\nS\tx\ty\n").spam.is_empty());
    }

    #[test]
    fn scanmail_flags_loud_spam_and_ignores_plain_mail() {
        let spam = scan(SPAM, None);
        assert!(spam.is_spam());
        assert!(spam.reasons.iter().any(|reason| reason.contains("viagra")));
        let ham = scan(HAM, None);
        assert!(!ham.is_spam(), "{ham:?}");
        let mut db = BayesDb::new();
        for _ in 0..5 {
            db.train_message(Class::Spam, SPAM);
            db.train_message(Class::Ham, HAM);
        }
        let with_bayes = scan(HAM, Some(&db));
        assert!(!with_bayes.is_spam());
    }
}
