//! One regular-expression adapter for `grep`, `sed`, `ed` and `awk`.
//!
//! [`regex::Regex`] does the matching.  Plan 9's grammar is kept by
//! normalising its escapes and by running multi-line, so `^` and `$` sit
//! at line ends and `.` stops at a newline.  Alternation is leftmost-first
//! as Rust defines it, not Plan 9's leftmost-longest.

#[derive(Clone, Debug)]
pub struct Regex {
    inner: regex::Regex,
    source: String,
}

/// One match: its byte range and its captures' (group 0 is the whole).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub captures: Vec<Option<(usize, usize)>>,
}

impl Regex {
    pub fn new(pattern: &str) -> Result<Regex, String> {
        let normalized = normalize(pattern);
        let inner = regex::RegexBuilder::new(&normalized)
            .multi_line(true)
            .build()
            .map_err(|error| error.to_string())?;
        if inner.captures_len() > 10 {
            return Err("more than 9 capture groups".into());
        }
        Ok(Regex { inner, source: pattern.to_string() })
    }

    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// The leftmost match in `text`.
    pub fn find(&self, text: &str) -> Option<(usize, usize)> {
        self.find_at(text, 0).map(|matched| (matched.start, matched.end))
    }

    /// The leftmost match beginning at or after `from`.
    pub fn find_at(&self, text: &str, from: usize) -> Option<Match> {
        if from > text.len() || !text.is_char_boundary(from) {
            return None;
        }
        let captures = self.inner.captures_at(text, from)?;
        let whole = captures.get(0)?;
        let captures = (0..captures.len())
            .map(|group| captures.get(group).map(|matched| (matched.start(), matched.end())))
            .collect();
        Some(Match { start: whole.start(), end: whole.end(), captures })
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.inner.is_match(text)
    }
}

/// Plan 9 escapes that Rust spells another way.
///
/// `\n` and `\t` keep their meaning; every other backslash before a
/// letter or digit is a literal in `regexp(6)`, while Rust would read a
/// character class or reject it.  Braces were literal too, so they are
/// escaped rather than becoming counted repetition.
fn normalize(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut characters = pattern.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some(escaped @ ('n' | 't')) => {
                    out.push('\\');
                    out.push(escaped);
                }
                Some(escaped) if escaped.is_ascii_alphanumeric() => out.push(escaped),
                Some(escaped) => {
                    out.push('\\');
                    out.push(escaped);
                }
                None => out.push('\\'),
            },
            '{' | '}' => {
                out.push('\\');
                out.push(character);
            }
            other => out.push(other),
        }
    }
    out
}

/// Bytes as a string, lossily: the commands work in characters.
pub fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `sub`/`gsub`'s replacement: `&` is the match, `\&` a literal one.
pub fn expand_replacement(template: &str, matched: &str) -> String {
    let mut out = String::new();
    let mut characters = template.chars();
    while let Some(character) = characters.next() {
        match character {
            '&' => out.push_str(matched),
            '\\' => match characters.next() {
                Some('&') => out.push('&'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            other => out.push(other),
        }
    }
    out
}

/// Replace the first match; answers the text and whether one was found.
pub fn replace_first(regex: &Regex, text: &str, template: &str) -> (String, bool) {
    let Some(matched) = regex.find_at(text, 0) else {
        return (text.to_string(), false);
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..matched.start]);
    out.push_str(&expand_replacement(template, &text[matched.start..matched.end]));
    out.push_str(&text[matched.end..]);
    (out, true)
}

/// Replace every non-overlapping match, left to right.
pub fn replace_all(regex: &Regex, text: &str, template: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut search = 0usize;
    let mut last_end = 0usize;
    let mut count = 0;
    while search <= text.len() {
        let Some(matched) = regex.find_at(text, search) else {
            break;
        };
        out.push_str(&text[last_end..matched.start]);
        out.push_str(&expand_replacement(template, &text[matched.start..matched.end]));
        count += 1;
        last_end = matched.end;
        if matched.start == matched.end {
            if matched.end >= text.len() {
                break;
            }
            let character = text[matched.end..].chars().next().expect("in range");
            out.push(character);
            last_end = matched.end + character.len_utf8();
            search = last_end;
        } else {
            search = matched.end;
        }
    }
    out.push_str(&text[last_end..]);
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(pattern: &str, text: &str) -> Option<(usize, usize)> {
        Regex::new(pattern).unwrap().find(text)
    }

    #[test]
    fn literals_wildcards_and_anchors() {
        assert_eq!(find("abc", "xxabcxx"), Some((2, 5)));
        assert_eq!(find("a.c", "abc"), Some((0, 3)));
        assert_eq!(find("a.c", "a\nc"), None);
        assert_eq!(find("^ab", "abc"), Some((0, 2)));
        assert_eq!(find("^ab", "cab"), None);
        assert_eq!(find("^ab", "x\nab"), Some((2, 4)));
        assert_eq!(find("bc$", "abc"), Some((1, 3)));
        assert_eq!(find("bc$", "abc\nx"), Some((1, 3)));
        assert_eq!(find("bc$", "abcd"), None);
        assert_eq!(find("^$", ""), Some((0, 0)));
    }

    #[test]
    fn repetition_and_alternation() {
        assert_eq!(find("ab*c", "ac"), Some((0, 2)));
        assert_eq!(find("ab+c", "ac"), None);
        assert_eq!(find("ab?c", "abc"), Some((0, 3)));
        assert_eq!(find("(a|b)+", "xxabba"), Some((2, 6)));
        assert_eq!(find("a|bc", "zbc"), Some((1, 3)));
        assert_eq!(find("(a+)+$", &"a".repeat(40)), Some((0, 40)));
    }

    #[test]
    fn classes_and_escapes() {
        assert_eq!(find("[a-c]+", "xxabcz"), Some((2, 5)));
        assert_eq!(find("[^a-c]+", "abcxyz"), Some((3, 6)));
        assert_eq!(find("[0-9]+", "a123b"), Some((1, 4)));
        assert_eq!(find("\\t", "a\tb"), Some((1, 2)));
        assert_eq!(find("a\\*b", "a*b"), Some((0, 3)));
        assert_eq!(find("\\.", "x.y"), Some((1, 2)));
        assert_eq!(find("[.]", "x.y"), Some((1, 2)));
        assert_eq!(find("a\\nb", "a\nb"), Some((0, 3)));
        assert_eq!(find("(a)\\1", "a1"), Some((0, 2)));
    }

    #[test]
    fn captures_are_grouped() {
        let matched = Regex::new("(a+)(b+)").unwrap().find_at("xaaabb", 0).unwrap();
        assert_eq!((matched.start, matched.end), (1, 6));
        assert_eq!(matched.captures[0], Some((1, 6)));
        assert_eq!(matched.captures[1], Some((1, 4)));
        assert_eq!(matched.captures[2], Some((4, 6)));
    }

    #[test]
    fn alternation_follows_branch_order() {
        assert_eq!(find("a*", "aaa"), Some((0, 3)));
        assert_eq!(find("a|ab", "ab"), Some((0, 1)));
        assert_eq!(find("(ab|a)", "ab"), Some((0, 2)));
    }

    #[test]
    fn sub_and_gsub_replacement() {
        let regex = Regex::new("o").unwrap();
        assert_eq!(replace_first(&regex, "foo", "0"), ("f0o".to_string(), true));
        assert_eq!(replace_all(&regex, "foo", "0"), ("f00".to_string(), 2));
        assert_eq!(replace_all(&regex, "abc", "x"), ("abc".to_string(), 0));
        let regex = Regex::new("[0-9]+").unwrap();
        assert_eq!(replace_all(&regex, "a1b22", "<&>"), ("a<1>b<22>".to_string(), 2));
        assert_eq!(expand_replacement(r"\&x", "m"), "&x");
    }

    #[test]
    fn bad_patterns_are_refused() {
        assert!(Regex::new("(").is_err());
        assert!(Regex::new("[a").is_err());
        assert!(Regex::new("*a").is_err());
        assert!(Regex::new("[]").is_err());
        assert!(Regex::new("(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)").is_err());
    }
}
