//! A small extended regular expression engine: `awk`'s and `ed`'s.
//!
//! Alternation, grouping, `.`, `*`, `+`, `?`, bracket classes with
//! ranges and negation, `^`, `$` and backslash escapes.  Matching is
//! breadth-first over positions, so a repetition cannot loop forever and
//! an alternation is not forced to its first branch.

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class { negated: bool, ranges: Vec<(char, char)> },
    Start,
    End,
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: usize, max: Option<usize> },
}

/// A compiled pattern.
#[derive(Clone, Debug)]
pub struct Regex {
    node: Node,
    source: String,
}

impl Regex {
    pub fn new(pattern: &str) -> Result<Regex, String> {
        let mut parser = Parser { characters: pattern.chars().collect(), index: 0 };
        let node = parser.alternation()?;
        if parser.index != parser.characters.len() {
            return Err(format!(
                "unexpected '{}' in regular expression",
                parser.characters[parser.index]
            ));
        }
        Ok(Regex { node, source: pattern.to_string() })
    }

    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// The leftmost, longest match in `text`.
    pub fn find(&self, text: &str) -> Option<(usize, usize)> {
        let characters: Vec<char> = text.chars().collect();
        for start in 0..=characters.len() {
            let mut ends = self.node.ends(&characters, start);
            if !ends.is_empty() {
                ends.sort_unstable();
                return Some((start, *ends.last().expect("not empty")));
            }
        }
        None
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find(text).is_some()
    }
}

impl Node {
    /// Every position the node can end at, from `start`.
    fn ends(&self, text: &[char], start: usize) -> Vec<usize> {
        match self {
            Node::Empty => vec![start],
            Node::Char(character) => {
                if text.get(start) == Some(character) {
                    vec![start + 1]
                } else {
                    Vec::new()
                }
            }
            Node::Any => {
                if start < text.len() {
                    vec![start + 1]
                } else {
                    Vec::new()
                }
            }
            Node::Class { negated, ranges } => match text.get(start) {
                Some(&character) => {
                    let inside =
                        ranges.iter().any(|&(low, high)| low <= character && character <= high);
                    if inside != *negated { vec![start + 1] } else { Vec::new() }
                }
                None => Vec::new(),
            },
            Node::Start => {
                if start == 0 {
                    vec![start]
                } else {
                    Vec::new()
                }
            }
            Node::End => {
                if start == text.len() {
                    vec![start]
                } else {
                    Vec::new()
                }
            }
            Node::Concat(nodes) => {
                let mut positions = vec![start];
                for node in nodes {
                    let mut next = Vec::new();
                    for position in positions {
                        next.extend(node.ends(text, position));
                    }
                    next.sort_unstable();
                    next.dedup();
                    if next.is_empty() {
                        return next;
                    }
                    positions = next;
                }
                positions
            }
            Node::Alt(nodes) => {
                let mut ends = Vec::new();
                for node in nodes {
                    ends.extend(node.ends(text, start));
                }
                ends.sort_unstable();
                ends.dedup();
                ends
            }
            Node::Repeat { node, min, max } => {
                let limit = max.unwrap_or(text.len().saturating_add(1));
                let mut ends = Vec::new();
                let mut level = vec![start];
                if *min == 0 {
                    ends.push(start);
                }
                for count in 1..=limit {
                    let mut next = Vec::new();
                    for position in &level {
                        next.extend(node.ends(text, *position));
                    }
                    next.sort_unstable();
                    next.dedup();
                    if next.is_empty() {
                        break;
                    }
                    if count >= *min {
                        ends.extend(next.iter().copied());
                    }
                    level = next;
                }
                ends.sort_unstable();
                ends.dedup();
                ends
            }
        }
    }
}

struct Parser {
    characters: Vec<char>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.characters.get(self.index).copied()
    }

    fn next(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.index += 1;
        Some(character)
    }

    fn alternation(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.concatenation()?];
        while self.peek() == Some('|') {
            self.index += 1;
            branches.push(self.concatenation()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().expect("one branch"))
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn concatenation(&mut self) -> Result<Node, String> {
        let mut nodes = Vec::new();
        while let Some(character) = self.peek() {
            if character == ')' || character == '|' {
                break;
            }
            nodes.push(self.repetition()?);
        }
        match nodes.len() {
            0 => Ok(Node::Empty),
            1 => Ok(nodes.pop().expect("one node")),
            _ => Ok(Node::Concat(nodes)),
        }
    }

    fn repetition(&mut self) -> Result<Node, String> {
        let mut node = self.atom()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.index += 1;
                    node = Node::Repeat { node: Box::new(node), min: 0, max: None };
                }
                Some('+') => {
                    self.index += 1;
                    node = Node::Repeat { node: Box::new(node), min: 1, max: None };
                }
                Some('?') => {
                    self.index += 1;
                    node = Node::Repeat { node: Box::new(node), min: 0, max: Some(1) };
                }
                _ => break,
            }
        }
        Ok(node)
    }

    fn atom(&mut self) -> Result<Node, String> {
        match self.next().ok_or("unexpected end of regular expression")? {
            '(' => {
                let node = self.alternation()?;
                if self.next() != Some(')') {
                    return Err("missing ')'".into());
                }
                Ok(node)
            }
            '.' => Ok(Node::Any),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '[' => self.class(),
            '\\' => {
                let character = self.next().ok_or("trailing backslash")?;
                Ok(Node::Char(character))
            }
            '*' | '+' | '?' => Err("repetition with nothing to repeat".into()),
            character => Ok(Node::Char(character)),
        }
    }

    fn class(&mut self) -> Result<Node, String> {
        let mut negated = false;
        if self.peek() == Some('^') {
            negated = true;
            self.index += 1;
        }
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let Some(character) = self.next() else {
                return Err("missing ']'".into());
            };
            if character == ']' && !first {
                break;
            }
            first = false;
            let low = if character == '\\' {
                self.next().ok_or("trailing backslash in class")?
            } else {
                character
            };
            if self.peek() == Some('-')
                && self.characters.get(self.index + 1).is_some_and(|&next| next != ']')
            {
                self.index += 1;
                let high = self.next().ok_or("missing range end")?;
                let high = if high == '\\' {
                    self.next().ok_or("trailing backslash in class")?
                } else {
                    high
                };
                if high < low {
                    return Err("range out of order".into());
                }
                ranges.push((low, high));
            } else {
                ranges.push((low, low));
            }
        }
        Ok(Node::Class { negated, ranges })
    }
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
    let characters: Vec<char> = text.chars().collect();
    let Some((start, end)) = regex.find(text) else {
        return (text.to_string(), false);
    };
    let matched: String = characters[start..end].iter().collect();
    let mut out: String = characters[..start].iter().collect();
    out.push_str(&expand_replacement(template, &matched));
    out.extend(characters[end..].iter());
    (out, true)
}

/// Replace every non-overlapping match, left to right.
pub fn replace_all(regex: &Regex, text: &str, template: &str) -> (String, usize) {
    let mut out = String::new();
    let mut rest = text;
    let mut count = 0;
    loop {
        let characters: Vec<char> = rest.chars().collect();
        let Some((start, end)) = regex.find(rest) else {
            out.push_str(rest);
            break;
        };
        out.extend(characters[..start].iter());
        let matched: String = characters[start..end].iter().collect();
        out.push_str(&expand_replacement(template, &matched));
        count += 1;
        if end == 0 {
            // An empty match at the start moves one character on.
            if let Some(character) = characters.first() {
                out.push(*character);
                rest = &rest[character.len_utf8()..];
                continue;
            }
            break;
        }
        rest = &rest[characters[..end].iter().map(|c| c.len_utf8()).sum::<usize>()..];
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_and_anchors() {
        assert!(Regex::new("abc").unwrap().is_match("xabcx"));
        assert!(!Regex::new("^abc").unwrap().is_match("xabc"));
        assert!(Regex::new("^abc$").unwrap().is_match("abc"));
        assert!(Regex::new("^$").unwrap().is_match(""));
    }

    #[test]
    fn quantifiers_are_greedy() {
        let regex = Regex::new("a+").unwrap();
        assert_eq!(regex.find("baaa"), Some((1, 4)));
        let regex = Regex::new("ab?c").unwrap();
        assert!(regex.is_match("ac"));
        assert!(regex.is_match("abc"));
        assert!(!regex.is_match("abbc"));
        let regex = Regex::new("a.*b").unwrap();
        assert_eq!(regex.find("a1b2b"), Some((0, 5)));
    }

    #[test]
    fn classes_and_alternation() {
        assert!(Regex::new("[a-c]+x").unwrap().is_match("abcx"));
        assert!(!Regex::new("[^a-c]+").unwrap().is_match("abc"));
        assert!(Regex::new("cat|dog").unwrap().is_match("hotdog"));
        assert_eq!(Regex::new("(ab|cd)+").unwrap().find("xabcd"), Some((1, 5)));
    }

    #[test]
    fn escapes_are_literal() {
        assert!(Regex::new(r"a\.b").unwrap().is_match("a.b"));
        assert!(!Regex::new(r"a\.b").unwrap().is_match("axb"));
        assert!(Regex::new(r"\[x\]").unwrap().is_match("[x]"));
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
    }
}
