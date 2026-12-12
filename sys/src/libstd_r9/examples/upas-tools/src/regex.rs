//! A small, total regular-expression engine for Plan 9 rewrite and filter
//! rules: literals, `.`, classes, `* + ?`, groups and alternation.
//!
//! Matching is case-insensitive and anchored at both ends, as `rewrite(6)`
//! requires.  Captures are available to replacement strings as `\1`…`\9`.

/// A compiled expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Regex {
    expr: Expr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Expr {
    Empty,
    Literal(char),
    Any,
    Class { negated: bool, items: Vec<ClassItem> },
    Group(Box<Expr>),
    Seq(Vec<Expr>),
    Alt(Vec<Expr>),
    Star(Box<Expr>),
    Plus(Box<Expr>),
    Opt(Box<Expr>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClassItem {
    Char(char),
    Range(char, char),
}

#[derive(Clone, Debug, Default)]
struct State {
    pos: usize,
    caps: Vec<Option<(usize, usize)>>,
}

impl Regex {
    /// Compile a pattern.  A malformed pattern is a literal.
    pub fn new(pattern: &str) -> Self {
        let mut parser = Parser { chars: pattern.chars().collect(), at: 0, groups: 0 };
        let mut expr = parser.alternation();
        if parser.at != parser.chars.len() {
            expr = Expr::Seq(vec![expr, Expr::Seq(parser.rest_literals())]);
        }
        Self { expr }
    }

    /// Whether the whole of `text` matches, and what the groups captured.
    pub fn captures(&self, text: &str) -> Option<Vec<Option<String>>> {
        let chars: Vec<char> = text.chars().flat_map(|ch| ch.to_lowercase()).collect();
        let mut states = eval(&self.expr, &chars, State::default());
        states.retain(|state| state.pos == chars.len());
        states.into_iter().next().map(|state| {
            state
                .caps
                .into_iter()
                .map(|cap| cap.map(|(start, end)| chars[start..end].iter().collect()))
                .collect()
        })
    }

    /// Whether the whole of `text` matches.
    pub fn is_match(&self, text: &str) -> bool {
        self.captures(text).is_some()
    }

    /// Expand an `ed`-style replacement: `&` is the whole match, `\1`…`\9`
    /// are groups, and `\s` and `\l` are replaced by the caller first.
    pub fn expand(&self, replacement: &str, text: &str) -> String {
        let Some(caps) = self.captures(text) else {
            return replacement.to_owned();
        };
        let lowered: Vec<char> = text.chars().flat_map(|ch| ch.to_lowercase()).collect();
        let mut out = String::new();
        let mut chars = replacement.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '&' => out.extend(lowered.iter()),
                '\\' => match chars.next() {
                    Some(digit @ '0'..='9') => {
                        let index = digit as usize - '0' as usize;
                        if index == 0 {
                            out.extend(lowered.iter());
                        } else if let Some(Some(group)) = caps.get(index - 1) {
                            out.push_str(group);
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

fn eval(expr: &Expr, input: &[char], state: State) -> Vec<State> {
    match expr {
        Expr::Empty => vec![state],
        Expr::Literal(want) => match input.get(state.pos) {
            Some(&ch) if ch == *want => vec![State { pos: state.pos + 1, caps: state.caps }],
            _ => Vec::new(),
        },
        Expr::Any => match input.get(state.pos) {
            Some(_) => vec![State { pos: state.pos + 1, caps: state.caps }],
            None => Vec::new(),
        },
        Expr::Class { negated, items } => match input.get(state.pos) {
            Some(&ch) => {
                let found = items.iter().any(|item| match item {
                    ClassItem::Char(want) => *want == ch,
                    ClassItem::Range(low, high) => *low <= ch && ch <= *high,
                });
                if found != *negated {
                    vec![State { pos: state.pos + 1, caps: state.caps }]
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        },
        Expr::Group(inner) => {
            let start = state.pos;
            let open = state.caps.len();
            let mut caps = state.caps;
            caps.push(None);
            let mut out = Vec::new();
            for mut state in eval(inner, input, State { pos: start, caps }) {
                state.caps[open] = Some((start, state.pos));
                out.push(state);
            }
            out
        }
        Expr::Seq(parts) => {
            let mut states = vec![state];
            for part in parts {
                let mut next = Vec::new();
                for state in states {
                    next.extend(eval(part, input, state));
                }
                states = next;
                if states.is_empty() {
                    break;
                }
            }
            states
        }
        Expr::Alt(parts) => {
            let mut out = Vec::new();
            for part in parts {
                out.extend(eval(part, input, state.clone()));
            }
            out
        }
        Expr::Star(inner) => closure(inner, input, state, true),
        Expr::Plus(inner) => closure(inner, input, state, false),
        Expr::Opt(inner) => {
            let mut out = vec![state.clone()];
            out.extend(eval(inner, input, state));
            out
        }
    }
}

fn closure(inner: &Expr, input: &[char], state: State, zero: bool) -> Vec<State> {
    let mut out = Vec::new();
    let mut frontier = if zero { vec![state] } else { eval(inner, input, state) };
    let mut seen = std::collections::BTreeSet::new();
    while let Some(current) = frontier.pop() {
        if !seen.insert((current.pos, format!("{:?}", current.caps))) {
            continue;
        }
        out.push(current.clone());
        for next in eval(inner, input, current) {
            if next.pos > 0 || zero {
                frontier.push(next);
            }
        }
    }
    out
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn take(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.at += 1;
        Some(ch)
    }

    fn alternation(&mut self) -> Expr {
        let mut parts = vec![self.sequence()];
        while self.peek() == Some('|') {
            self.at += 1;
            parts.push(self.sequence());
        }
        if parts.len() == 1 { parts.pop().unwrap_or(Expr::Empty) } else { Expr::Alt(parts) }
    }

    fn sequence(&mut self) -> Expr {
        let mut parts = Vec::new();
        while let Some(ch) = self.peek() {
            if matches!(ch, ')' | '|') {
                break;
            }
            let atom = self.atom();
            let atom = match self.peek() {
                Some('*') => {
                    self.at += 1;
                    Expr::Star(Box::new(atom))
                }
                Some('+') => {
                    self.at += 1;
                    Expr::Plus(Box::new(atom))
                }
                Some('?') => {
                    self.at += 1;
                    Expr::Opt(Box::new(atom))
                }
                _ => atom,
            };
            parts.push(atom);
        }
        match parts.len() {
            0 => Expr::Empty,
            1 => parts.pop().unwrap_or(Expr::Empty),
            _ => Expr::Seq(parts),
        }
    }

    fn atom(&mut self) -> Expr {
        match self.take() {
            Some('(') => {
                self.groups += 1;
                let inner = self.alternation();
                if self.peek() == Some(')') {
                    self.at += 1;
                }
                Expr::Group(Box::new(inner))
            }
            Some('[') => self.class(),
            Some('.') => Expr::Any,
            Some('\\') => match self.take() {
                Some(ch) => Expr::Literal(ch.to_ascii_lowercase()),
                None => Expr::Literal('\\'),
            },
            Some(ch) => Expr::Literal(ch.to_ascii_lowercase()),
            None => Expr::Empty,
        }
    }

    fn class(&mut self) -> Expr {
        let negated = if self.peek() == Some('^') {
            self.at += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        while let Some(ch) = self.take() {
            if ch == ']' && !first {
                break;
            }
            first = false;
            let ch = if ch == '\\' { self.take().unwrap_or('\\') } else { ch };
            let ch = ch.to_ascii_lowercase();
            if self.peek() == Some('-')
                && self.chars.get(self.at + 1).is_some_and(|&next| next != ']')
            {
                self.at += 1;
                let high = self.take().unwrap_or(ch).to_ascii_lowercase();
                items.push(ClassItem::Range(ch, high));
            } else {
                items.push(ClassItem::Char(ch));
            }
        }
        Expr::Class { negated, items }
    }

    fn rest_literals(&mut self) -> Vec<Expr> {
        let mut out = Vec::new();
        while let Some(ch) = self.take() {
            out.push(Expr::Literal(ch.to_ascii_lowercase()));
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
    }

    #[test]
    fn groups_and_expansion() {
        let regex = Regex::new(r"([^!]*)!(.*)");
        let caps = regex.captures("example.com!bob").unwrap();
        assert_eq!(caps[0].as_deref(), Some("example.com"));
        assert_eq!(caps[1].as_deref(), Some("bob"));
        assert_eq!(regex.expand(r"\2@\1", "example.com!bob"), "bob@example.com");
        assert_eq!(regex.expand("&", "example.com!bob"), "example.com!bob");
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
