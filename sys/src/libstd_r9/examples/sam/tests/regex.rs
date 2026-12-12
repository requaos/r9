#![allow(clippy::invalid_regex)]

use sam::regex::{Regex, RegexError};

fn find(pattern: &str, text: &str) -> Option<(usize, usize)> {
    Regex::new(pattern).unwrap().find(text, 0).map(|found| (found.start, found.end))
}

#[test]
fn literals_dot_and_quantifiers_match() {
    assert_eq!(find("abc", "xxabcxx"), Some((2, 5)));
    assert_eq!(find("a.c", "abc"), Some((0, 3)));
    assert_eq!(find("a.c", "a\nc"), None);
    assert_eq!(find("ab*c", "ac"), Some((0, 2)));
    assert_eq!(find("ab*c", "abbbc"), Some((0, 5)));
    assert_eq!(find("ab+c", "ac"), None);
    assert_eq!(find("ab+c", "abbc"), Some((0, 4)));
    assert_eq!(find("ab?c", "ac"), Some((0, 2)));
    assert_eq!(find("ab?c", "abc"), Some((0, 3)));
}

#[test]
fn alternation_and_groups_capture() {
    assert_eq!(find("cat|dog", "hotdog"), Some((3, 6)));
    let regex = Regex::new("(a+)(b+)").unwrap();
    let found = regex.find("xxaaabbbyy", 0).unwrap();
    assert_eq!((found.start, found.end), (2, 8));
    assert_eq!(found.captures[0], Some((2, 8)));
    assert_eq!(found.captures[1], Some((2, 5)));
    assert_eq!(found.captures[2], Some((5, 8)));
}

#[test]
fn matching_is_leftmost_longest() {
    assert_eq!(find("a|ab", "ab"), Some((0, 2)));
    let regex = Regex::new("(a|ab)").unwrap();
    let found = regex.find("ab", 0).unwrap();
    assert_eq!(found.captures[1], Some((0, 2)));
    assert_eq!(find("a*", "aaa"), Some((0, 3)));
    assert_eq!(find("a*", "bbb"), Some((0, 0)));
}

#[test]
fn anchors_respect_lines() {
    let text = "bar\nfoo\nbaz\n";
    let regex = Regex::new("^foo$").unwrap();
    let found = regex.find(text, 0).unwrap();
    assert_eq!((found.start, found.end), (4, 7));
    assert_eq!(find("^bar", text), Some((0, 3)));
    assert_eq!(find("baz$", text), Some((8, 11)));
    assert_eq!(find("^nope", text), None);
    assert_eq!(find("^foo", "xfoo"), None);
}

#[test]
fn classes_support_ranges_negation_and_utf8() {
    assert_eq!(find("[a-c]+", "xxabcxx"), Some((2, 5)));
    assert_eq!(find("[^a-c]+", "abcXYZabc"), Some((3, 6)));
    assert_eq!(find("[α-ω]+", "xαβγy"), Some((1, 7)));
    assert_eq!(find("[\\]x]+", "]x]"), Some((0, 3)));
}

#[test]
fn escapes_reach_newline_and_literal_metacharacters() {
    assert_eq!(find("a\\nb", "a\nb"), Some((0, 3)));
    assert_eq!(find("\\.", "a.b"), Some((1, 2)));
    assert_eq!(find("\\*", "a*b"), Some((1, 2)));
    assert_eq!(find("\\t", "a\tb"), Some((1, 2)));
}

#[test]
fn find_from_skips_earlier_matches_and_keeps_anchors() {
    let regex = Regex::new("ab").unwrap();
    assert_eq!(regex.find("abab", 1).unwrap().start, 2);
    assert!(regex.find("abab", 4).is_none());
    let anchored = Regex::new("^b").unwrap();
    assert_eq!(anchored.find("a\nb", 1).unwrap().start, 2);
}

#[test]
fn pathological_nesting_stays_linear() {
    let text = format!("{}X", "a".repeat(5000));
    let regex = Regex::new("(a+)+$").unwrap();
    assert!(regex.find(&text, 0).is_none());
    let regex = Regex::new("(a|aa)+$").unwrap();
    assert!(regex.find(&text, 0).is_none());
}

#[test]
fn empty_and_invalid_patterns_are_reported() {
    let empty = Regex::new("").unwrap();
    let found = empty.find("abc", 0).unwrap();
    assert_eq!((found.start, found.end), (0, 0));

    assert!(matches!(Regex::new("("), Err(RegexError::Unclosed('('))));
    assert!(matches!(Regex::new(")"), Err(RegexError::Unexpected(')'))));
    assert!(matches!(Regex::new("[z-a]"), Err(RegexError::InvalidRange('z', 'a'))));
    assert!(Regex::new("((((((((((a))))))))))").is_err());
}
