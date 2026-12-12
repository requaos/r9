//! `mk`'s `:R:` rules use the `regex` crate; the parser below keeps the
//! small AST that `lex` needs to build its NFA and DFA.

use regex::Regex as Compiled;

/// One group's matched span, in byte offsets.
type Capture = Option<(usize, usize)>;

/// One node of a compiled expression.
#[derive(Clone, Debug)]
pub enum Node {
    Empty,
    Char(char),
    Any,
    Class { ranges: Vec<(char, char)>, negated: bool },
    Start,
    End,
    Group(usize, Box<Node>),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: usize, max: Option<usize> },
}

/// A compiled expression and its group count.
#[derive(Clone, Debug)]
pub struct Regex {
    pub groups: usize,
    pub source: String,
    inner: Compiled,
}

/// Where an expression matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    /// `captures[0]` is the whole match; `1..` are the parenthesised groups.
    pub captures: Vec<Capture>,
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

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn alt(&mut self) -> Result<Node, String> {
        let mut arms = vec![self.concat()?];
        loop {
            let plan9 = self.peek() == Some('\\') && self.chars.get(self.at + 1) == Some(&'|');
            if self.peek() == Some('|') {
                self.at += 1;
            } else if plan9 {
                self.at += 2;
            } else {
                break;
            }
            arms.push(self.concat()?);
        }
        Ok(if arms.len() == 1 { arms.pop().unwrap() } else { Node::Alt(arms) })
    }

    fn concat(&mut self) -> Result<Node, String> {
        let mut parts = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' || c == '\\' && self.chars.get(self.at + 1) == Some(&')') {
                break;
            }
            parts.push(self.repeat()?);
        }
        Ok(match parts.len() {
            0 => Node::Empty,
            1 => parts.pop().unwrap(),
            _ => Node::Concat(parts),
        })
    }

    fn repeat(&mut self) -> Result<Node, String> {
        let mut node = self.atom()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.at += 1;
                    node = Node::Repeat { node: Box::new(node), min: 0, max: None };
                }
                Some('+') => {
                    self.at += 1;
                    node = Node::Repeat { node: Box::new(node), min: 1, max: None };
                }
                Some('?') => {
                    self.at += 1;
                    node = Node::Repeat { node: Box::new(node), min: 0, max: Some(1) };
                }
                Some('{') => {
                    let save = self.at;
                    self.at += 1;
                    let mut min = String::new();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() {
                            min.push(c);
                            self.at += 1;
                        } else {
                            break;
                        }
                    }
                    if self.eat(',') {
                        let mut max = String::new();
                        while let Some(c) = self.peek() {
                            if c.is_ascii_digit() {
                                max.push(c);
                                self.at += 1;
                            } else {
                                break;
                            }
                        }
                        if self.eat('}') && !min.is_empty() {
                            let min: usize = min.parse().unwrap_or(0);
                            let max = if max.is_empty() { None } else { max.parse().ok() };
                            node = Node::Repeat { node: Box::new(node), min, max };
                            continue;
                        }
                    }
                    self.at = save;
                    break;
                }
                _ => break,
            }
        }
        Ok(node)
    }

    fn atom(&mut self) -> Result<Node, String> {
        let c = self.next().ok_or("unexpected end of expression")?;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '[' => self.class()?,
            '(' => {
                self.groups += 1;
                let group = self.groups;
                let inner = self.alt()?;
                if !self.eat(')') {
                    return Err("missing )".to_string());
                }
                Node::Group(group, Box::new(inner))
            }
            '\\' => match self.next().ok_or("trailing backslash")? {
                '(' => {
                    self.groups += 1;
                    let group = self.groups;
                    let inner = self.alt()?;
                    if !(self.eat('\\') && self.eat(')')) {
                        return Err("missing \\)".to_string());
                    }
                    Node::Group(group, Box::new(inner))
                }
                'n' => Node::Char('\n'),
                't' => Node::Char('\t'),
                'r' => Node::Char('\r'),
                c => Node::Char(c),
            },
            c => Node::Char(c),
        })
    }

    fn class(&mut self) -> Result<Node, String> {
        let negated = self.eat('^');
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let Some(c) = self.next() else {
                return Err("missing ]".to_string());
            };
            if c == ']' && !first {
                break;
            }
            first = false;
            let c = if c == '\\' { self.next().ok_or("trailing backslash in class")? } else { c };
            if self.peek() == Some('-') && self.chars.get(self.at + 1) != Some(&']') {
                self.at += 1;
                let end = self.next().ok_or("missing class end")?;
                ranges.push((c, end));
            } else {
                ranges.push((c, c));
            }
        }
        Ok(Node::Class { ranges, negated })
    }
}

/// Parse a Plan 9 expression into the AST `lex` determinizes.
pub fn parse(source: &str) -> Result<Node, String> {
    let mut parser = Parser { chars: source.chars().collect(), at: 0, groups: 0 };
    let node = parser.alt()?;
    if parser.at != parser.chars.len() {
        return Err(format!("unexpected {} in regexp", parser.chars[parser.at]));
    }
    Ok(node)
}

impl Regex {
    pub fn compile(source: &str) -> Result<Regex, String> {
        let translated = translate(source);
        let inner = Compiled::new(&translated).map_err(|e| e.to_string())?;
        Ok(Regex { groups: inner.captures_len() - 1, source: source.to_string(), inner })
    }

    /// The leftmost match, with its groups.
    pub fn find(&self, text: &str) -> Option<Match> {
        let captures = self.inner.captures(text)?;
        let whole = captures.get(0)?;
        Some(Match {
            start: whole.start(),
            end: whole.end(),
            captures: (0..captures.len())
                .map(|index| captures.get(index).map(|m| (m.start(), m.end())))
                .collect(),
        })
    }

    /// Whether the expression matches anywhere in `text`.
    pub fn is_match(&self, text: &str) -> bool {
        self.inner.is_match(text)
    }

    /// The whole text matched from the first character.
    pub fn full_match(&self, text: &str) -> Option<Match> {
        let m = self.find(text)?;
        if m.start == 0 && m.end == text.len() { Some(m) } else { None }
    }
}

/// Plan 9 writes groups as `\(`/`\)` and alternation as `\|`; every other
/// backslash escape is a literal character.
fn translate(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if c != '\\' {
            out.push(c);
            at += 1;
            continue;
        }
        let Some(&next) = chars.get(at + 1) else {
            out.push_str("\\\\");
            break;
        };
        match next {
            '|' => out.push('|'),
            '(' => out.push('('),
            ')' => out.push(')'),
            'n' => out.push_str("\\n"),
            't' => out.push_str("\\t"),
            'r' => out.push_str("\\r"),
            other => out.push_str(&regex::escape(&other.to_string())),
        }
        at += 2;
    }
    out
}

/// Substitute `\1`…`\9` in `template` with the captures of `m`.
pub fn expand(template: &str, text: &str, m: &Match) -> String {
    let mut out = String::new();
    let mut iter = template.chars().peekable();
    while let Some(c) = iter.next() {
        if c == '\\' {
            match iter.peek().copied() {
                Some(d @ '0'..='9') => {
                    iter.next();
                    let index = d.to_digit(10).unwrap_or(0) as usize;
                    if let Some(Some((a, b))) = m.captures.get(index)
                        && let Some(slice) = text.get(*a..*b)
                    {
                        out.push_str(slice);
                    }
                }
                Some('\\') => {
                    iter.next();
                    out.push('\\');
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_and_repeats() {
        let r = Regex::compile("[a-z]+[0-9]*").unwrap();
        assert!(r.full_match("abc123").is_some());
        assert!(r.full_match("abc").is_some());
        assert!(r.full_match("123").is_none());
    }

    #[test]
    fn groups_and_alternation() {
        let r = Regex::compile("(a|b)c").unwrap();
        let m = r.full_match("bc").unwrap();
        assert_eq!(m.captures[1], Some((0, 1)));
    }

    #[test]
    fn greedy_group_reaches_the_suffix() {
        let r = Regex::compile("(.*).o").unwrap();
        let m = r.find("foo.o").unwrap();
        assert_eq!(m.captures[1], Some((0, 3)), "{m:?}");
    }

    #[test]
    fn plan9_group_spelling() {
        let r = Regex::compile("\\(ab\\)*c").unwrap();
        assert!(r.full_match("ababc").is_some());
    }

    #[test]
    fn plan9_escapes_are_literals() {
        let r = Regex::compile("a[|]b\\d").unwrap();
        assert!(r.full_match("a|bd").is_some());
        assert!(r.full_match("ad").is_none());
    }

    #[test]
    fn the_ast_parser_feeds_lexgen() {
        let node = parse("[a-z]+").unwrap();
        assert!(matches!(node, Node::Repeat { min: 1, max: None, .. }));
    }
}
