//! A thin adapter over [`regex::Regex`] for Plan 9 `rewrite(6)` and
//! `filterkit` rules: case-insensitive and anchored at both ends, with
//! `\1`…`\9` captures available to replacement strings.

/// A compiled expression.
#[derive(Clone, Debug)]
pub struct Regex {
    inner: regex::Regex,
    source: String,
}

impl PartialEq for Regex {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl Eq for Regex {}

impl Regex {
    /// Compile a pattern.  A malformed pattern is matched literally.
    pub fn new(pattern: &str) -> Self {
        let anchored = format!("^(?:{pattern})$");
        let inner = regex::RegexBuilder::new(&anchored)
            .case_insensitive(true)
            .build()
            .or_else(|_| {
                regex::RegexBuilder::new(&format!("^{}$", regex::escape(pattern)))
                    .case_insensitive(true)
                    .build()
            })
            .expect("escaped literal always compiles");
        Self { inner, source: pattern.to_owned() }
    }

    /// Whether the whole of `text` matches, and what the groups captured.
    /// Group zero (the whole match) is not included.
    pub fn captures(&self, text: &str) -> Option<Vec<Option<String>>> {
        let lowered = text.to_lowercase();
        let captures = self.inner.captures(&lowered)?;
        Some(
            (1..captures.len())
                .map(|index| captures.get(index).map(|group| group.as_str().to_owned()))
                .collect(),
        )
    }

    /// Whether the whole of `text` matches.
    pub fn is_match(&self, text: &str) -> bool {
        self.inner.is_match(&text.to_lowercase())
    }

    /// Expand an `ed`-style replacement: `&` is the whole match, `\1`…`\9`
    /// are groups, and `\s` and `\l` are replaced by the caller first.
    pub fn expand(&self, replacement: &str, text: &str) -> String {
        let lowered = text.to_lowercase();
        let Some(captures) = self.inner.captures(&lowered) else {
            return replacement.to_owned();
        };
        let mut out = String::new();
        let mut chars = replacement.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '&' => out.push_str(captures.get(0).map_or("", |group| group.as_str())),
                '\\' => match chars.next() {
                    Some(digit @ '0'..='9') => {
                        let index = digit as usize - '0' as usize;
                        if let Some(group) = captures.get(index) {
                            out.push_str(group.as_str());
                        }
                    }
                    Some(other) => out.push(other),
                    None => out.push('\\'),
                },
                _ => out.push(ch),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_anchors_and_wildcards() {
        assert!(Regex::new("local!(.*)").is_match("local!glenda"));
        assert!(!Regex::new("local!(.*)").is_match("remote!glenda"));
        assert!(Regex::new(".*@.*").is_match("a@b"));
        assert!(Regex::new("[^!@.]+").is_match("glenda"));
        assert!(!Regex::new("[^!@.]+").is_match("a@b"));
        assert!(Regex::new("a?b+").is_match("b"));
        assert!(Regex::new("a?b+").is_match("abb"));
        assert!(!Regex::new("a?b+").is_match("ac"));
        assert!(Regex::new("(a|bb)c").is_match("bbc"));
        assert!(Regex::new(r"a\.b").is_match("a.b"));
        assert!(!Regex::new(r"a\.b").is_match("axb"));
        assert!(Regex::new(r"(.*\.)?example\.com").is_match("mail.example.com"));
    }

    #[test]
    fn groups_and_expansion() {
        let regex = Regex::new(r"([^!]*)!(.*)");
        let caps = regex.captures("example.com!bob").unwrap();
        assert_eq!(caps[0].as_deref(), Some("example.com"));
        assert_eq!(caps[1].as_deref(), Some("bob"));
        assert_eq!(regex.expand(r"\2@\1", "example.com!bob"), "bob@example.com");
        assert_eq!(regex.expand("&", "example.com!bob"), "example.com!bob");
        assert_eq!(regex.expand(r"\0", "example.com!bob"), "example.com!bob");
    }

    #[test]
    fn matching_is_case_insensitive() {
        assert!(Regex::new("LOCAL!(.*)").is_match("local!Glenda"));
        assert_eq!(Regex::new("(.*)!(.*)").expand(r"\2@\1", "Example.COM!Bob"), "bob@example.com");
    }

    #[test]
    fn malformed_patterns_are_total() {
        for pattern in ["", "(", "[", "*", "\\", "a|", "[]", "[z-a]"] {
            let regex = Regex::new(pattern);
            let _ = regex.is_match("anything");
            let _ = regex.expand("x", "anything");
        }
    }
}
