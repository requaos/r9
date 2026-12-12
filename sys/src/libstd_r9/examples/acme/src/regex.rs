//! A small backtracking regular-expression engine for acme addresses and
//! Plan 9 plumbing rules.
//!
//! It supports literals, `.`, `*`, `+`, `?`, `^`, `$`, character classes,
//! parentheses and alternation.  Every constructor and every match is
//! total: malformed patterns are treated as the literal text that could be
//! read, and no input can make the engine panic.

/// The capture slots of one match; slot 0 is the whole match.
pub type Captures = Vec<Option<(usize, usize)>>;

/// A compiled pattern.
#[derive(Clone, Debug)]
pub struct Regex {
    ast: Node,
    groups: usize,
    source: String,
}

/// One successful match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    /// The first character.
    pub start: usize,
    /// One past the last character.
    pub end: usize,
    /// Capture slots; slot 0 is the whole match.
    pub captures: Captures,
}

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Literal(char),
    Any,
    Class { negated: bool, ranges: Vec<(char, char)> },
    Start,
    End,
    Group(usize, Box<Node>),
    Sequence(Vec<Node>),
    Alternate(Vec<Node>),
    Star(Box<Node>),
    Plus(Box<Node>),
    Quest(Box<Node>),
}

impl Regex {
    /// Compile `pattern`; a pattern that does not parse is matched as far
    /// as it was read, never refused with a panic.
    pub fn new(pattern: &str) -> Self {
        let chars: Vec<char> = pattern.chars().collect();
        let mut parser = Parser { chars, pos: 0, groups: 1 };
        let ast = parser.parse_alternate();
        Self { ast, groups: parser.groups, source: pattern.to_owned() }
    }

    /// The pattern text.
    pub fn pattern(&self) -> &str {
        &self.source
    }

    /// The number of capture slots, whole-match slot included.
    pub fn group_count(&self) -> usize {
        self.groups
    }

    /// Whether the pattern occurs anywhere.
    pub fn is_match(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    /// The first match, scanning from the start.
    pub fn find(&self, text: &str) -> Option<Match> {
        self.find_from(text, 0)
    }

    /// The first match whose start is at or after `from`.
    pub fn find_from(&self, text: &str, from: usize) -> Option<Match> {
        let chars: Vec<char> = text.chars().collect();
        let from = from.min(chars.len());
        for start in from..=chars.len() {
            if let Some(found) = self.match_at(&chars, start) {
                return Some(found);
            }
        }
        None
    }

    /// Every non-overlapping match, left to right.
    pub fn find_all(&self, text: &str) -> Vec<Match> {
        let mut out = Vec::new();
        let mut at = 0;
        while at <= text.chars().count() {
            let Some(found) = self.find_from(text, at) else { break };
            let end = found.end;
            out.push(found);
            at = if end > at { end } else { at + 1 };
        }
        out
    }

    /// Whether the whole of `text` matches.
    pub fn is_full_match(&self, text: &str) -> bool {
        self.find(text).is_some_and(|found| found.start == 0 && found.end == text.chars().count())
    }

    fn match_at(&self, chars: &[char], start: usize) -> Option<Match> {
        let results = match_node(&self.ast, chars, start, self.groups);
        let (end, mut captures) = results.into_iter().max_by_key(|(end, _)| *end)?;
        captures[0] = Some((start, end));
        Some(Match { start, end, captures })
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() {
            self.pos += 1;
        }
        ch
    }

    fn parse_alternate(&mut self) -> Node {
        let mut alternatives = vec![self.parse_sequence()];
        while self.peek() == Some('|') {
            self.bump();
            alternatives.push(self.parse_sequence());
        }
        if alternatives.len() == 1 {
            alternatives.pop().unwrap_or(Node::Empty)
        } else {
            Node::Alternate(alternatives)
        }
    }

    fn parse_sequence(&mut self) -> Node {
        let mut nodes = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            nodes.push(self.parse_repeat());
        }
        match nodes.len() {
            0 => Node::Empty,
            1 => nodes.pop().unwrap_or(Node::Empty),
            _ => Node::Sequence(nodes),
        }
    }

    fn parse_repeat(&mut self) -> Node {
        let mut node = self.parse_atom();
        loop {
            match self.peek() {
                Some('*') => {
                    self.bump();
                    node = Node::Star(Box::new(node));
                }
                Some('+') => {
                    self.bump();
                    node = Node::Plus(Box::new(node));
                }
                Some('?') => {
                    self.bump();
                    node = Node::Quest(Box::new(node));
                }
                _ => break,
            }
        }
        node
    }

    fn parse_atom(&mut self) -> Node {
        match self.bump() {
            None => Node::Empty,
            Some('(') => {
                let mut capturing = true;
                if self.peek() == Some('?') {
                    self.bump();
                    if self.peek() == Some(':') {
                        self.bump();
                    }
                    capturing = false;
                }
                let index = if capturing {
                    let index = self.groups;
                    self.groups += 1;
                    index
                } else {
                    0
                };
                let inner = self.parse_alternate();
                if self.peek() == Some(')') {
                    self.bump();
                }
                if capturing { Node::Group(index, Box::new(inner)) } else { inner }
            }
            Some('[') => self.parse_class(),
            Some('.') => Node::Any,
            Some('^') => Node::Start,
            Some('$') => Node::End,
            Some('\\') => match self.bump() {
                Some('d') => Node::Class { negated: false, ranges: vec![('0', '9')] },
                Some('w') => Node::Class {
                    negated: false,
                    ranges: vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')],
                },
                Some('s') => Node::Class {
                    negated: false,
                    ranges: vec![(' ', ' '), ('\t', '\t'), ('\n', '\n'), ('\r', '\r')],
                },
                Some(other) => Node::Literal(other),
                None => Node::Literal('\\'),
            },
            Some(ch) => Node::Literal(ch),
        }
    }

    fn parse_class(&mut self) -> Node {
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut first = true;
        while let Some(ch) = self.peek() {
            if ch == ']' && !first {
                self.bump();
                break;
            }
            first = false;
            let mut low = self.bump().unwrap_or(']');
            if low == '\\' {
                low = self.bump().unwrap_or('\\');
            }
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).copied().is_some_and(|next| next != ']')
            {
                self.bump();
                let mut high = self.bump().unwrap_or(low);
                if high == '\\' {
                    high = self.bump().unwrap_or('\\');
                }
                if high < low {
                    std::mem::swap(&mut low, &mut high);
                }
                ranges.push((low, high));
            } else {
                ranges.push((low, low));
            }
        }
        Node::Class { negated, ranges }
    }
}

fn empty_captures(groups: usize) -> Captures {
    vec![None; groups]
}

fn merge(base: &Captures, extra: &Captures) -> Captures {
    let mut merged = base.clone();
    for (index, slot) in extra.iter().enumerate() {
        if slot.is_some() && index < merged.len() {
            merged[index] = *slot;
        }
    }
    merged
}

fn class_matches(negated: bool, ranges: &[(char, char)], ch: char) -> bool {
    let inside = ranges.iter().any(|&(low, high)| ch >= low && ch <= high);
    inside != negated
}

fn match_node(node: &Node, chars: &[char], pos: usize, groups: usize) -> Vec<(usize, Captures)> {
    match node {
        Node::Empty => vec![(pos, empty_captures(groups))],
        Node::Literal(want) => match chars.get(pos) {
            Some(&ch) if ch == *want => vec![(pos + 1, empty_captures(groups))],
            _ => Vec::new(),
        },
        Node::Any => match chars.get(pos) {
            Some(_) => vec![(pos + 1, empty_captures(groups))],
            None => Vec::new(),
        },
        Node::Class { negated, ranges } => match chars.get(pos) {
            Some(&ch) if class_matches(*negated, ranges, ch) => {
                vec![(pos + 1, empty_captures(groups))]
            }
            _ => Vec::new(),
        },
        Node::Start => {
            if pos == 0 {
                vec![(pos, empty_captures(groups))]
            } else {
                Vec::new()
            }
        }
        Node::End => {
            if pos == chars.len() {
                vec![(pos, empty_captures(groups))]
            } else {
                Vec::new()
            }
        }
        Node::Group(index, inner) => match_node(inner, chars, pos, groups)
            .into_iter()
            .map(|(end, mut captures)| {
                if *index < captures.len() {
                    captures[*index] = Some((pos, end));
                }
                (end, captures)
            })
            .collect(),
        Node::Sequence(nodes) => {
            let mut states = vec![(pos, empty_captures(groups))];
            for child in nodes {
                let mut next = Vec::new();
                for (at, captures) in &states {
                    for (end, child_captures) in match_node(child, chars, *at, groups) {
                        next.push((end, merge(captures, &child_captures)));
                    }
                }
                states = next;
                if states.is_empty() {
                    break;
                }
            }
            states
        }
        Node::Alternate(alternatives) => {
            let mut out = Vec::new();
            for alternative in alternatives {
                out.extend(match_node(alternative, chars, pos, groups));
            }
            out
        }
        Node::Star(inner) => repeat_node(inner, chars, pos, groups, false),
        Node::Plus(inner) => repeat_node(inner, chars, pos, groups, true),
        Node::Quest(inner) => {
            let mut out = vec![(pos, empty_captures(groups))];
            out.extend(match_node(inner, chars, pos, groups));
            out
        }
    }
}

fn repeat_node(
    inner: &Node,
    chars: &[char],
    pos: usize,
    groups: usize,
    at_least_one: bool,
) -> Vec<(usize, Captures)> {
    let mut out = Vec::new();
    let mut frontier = vec![(pos, empty_captures(groups))];
    if !at_least_one {
        out.push((pos, empty_captures(groups)));
    }
    for _ in 0..=chars.len() {
        let mut next = Vec::new();
        for (at, captures) in &frontier {
            for (end, child_captures) in match_node(inner, chars, *at, groups) {
                if end == *at {
                    continue;
                }
                next.push((end, merge(captures, &child_captures)));
            }
        }
        if next.is_empty() {
            break;
        }
        out.extend(next.clone());
        frontier = next;
        if out.len() > 16_384 {
            break;
        }
    }
    out
}
