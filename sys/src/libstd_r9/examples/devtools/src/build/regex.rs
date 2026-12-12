//! The regular-expression engine behind `mk`'s `:R:` rules and `lex`:
//! Plan 9 syntax (with the Unix spellings accepted too), backtracking,
//! leftmost-greedy, with numbered groups for `\1`…`\9` and `stem0`…`stem9`.

/// One group's matched span.
type Capture = Option<(usize, usize)>;
/// One end position and the captures that reached it.
type Ends = Vec<(usize, Vec<Capture>)>;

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
    pub node: Node,
    pub groups: usize,
    pub source: String,
}

/// Where an expression matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    /// `captures[0]` is the whole match; `1..` are the parenthesised groups.
    pub captures: Vec<Option<(usize, usize)>>,
}

struct Parser<'a> {
    chars: Vec<char>,
    at: usize,
    groups: usize,
    _text: &'a str,
}

impl<'a> Parser<'a> {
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

impl Regex {
    pub fn compile(source: &str) -> Result<Regex, String> {
        let mut parser =
            Parser { chars: source.chars().collect(), at: 0, groups: 0, _text: source };
        let node = parser.alt()?;
        if parser.at != parser.chars.len() {
            return Err(format!("unexpected {} in regexp", parser.chars[parser.at]));
        }
        Ok(Regex { node, groups: parser.groups, source: source.to_string() })
    }

    /// The leftmost match, with its groups.
    pub fn find(&self, text: &str) -> Option<Match> {
        let chars: Vec<char> = text.chars().collect();
        for start in 0..=chars.len() {
            let caps = vec![None; self.groups + 1];
            let mut ends = Vec::new();
            self.ends(&self.node, &chars, start, &caps, &mut ends);
            if let Some((end, mut caps)) = ends.into_iter().next() {
                caps[0] = Some((start, end));
                return Some(Match { start, end, captures: caps });
            }
        }
        None
    }

    /// Whether the expression matches anywhere in `text`.
    pub fn is_match(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    /// The whole text matched from the first character.
    pub fn full_match(&self, text: &str) -> Option<Match> {
        let m = self.find(text)?;
        if m.start == 0 && m.end == text.chars().count() { Some(m) } else { None }
    }

    fn ends(
        &self,
        node: &Node,
        text: &[char],
        pos: usize,
        caps: &[Option<(usize, usize)>],
        out: &mut Ends,
    ) {
        match node {
            Node::Empty => out.push((pos, caps.to_vec())),
            Node::Char(c) => {
                if text.get(pos) == Some(c) {
                    out.push((pos + 1, caps.to_vec()));
                }
            }
            Node::Any => {
                if pos < text.len() && text[pos] != '\n' {
                    out.push((pos + 1, caps.to_vec()));
                }
            }
            Node::Class { ranges, negated } => {
                if let Some(&c) = text.get(pos) {
                    let inside = ranges.iter().any(|&(a, b)| c >= a && c <= b);
                    if inside != *negated {
                        out.push((pos + 1, caps.to_vec()));
                    }
                }
            }
            Node::Start => {
                if pos == 0 {
                    out.push((pos, caps.to_vec()));
                }
            }
            Node::End => {
                if pos == text.len() {
                    out.push((pos, caps.to_vec()));
                }
            }
            Node::Group(index, inner) => {
                let mut ends = Vec::new();
                self.ends(inner, text, pos, caps, &mut ends);
                for (end, mut caps) in ends {
                    caps[*index] = Some((pos, end));
                    out.push((end, caps));
                }
            }
            Node::Concat(parts) => {
                let mut states = vec![(pos, caps.to_vec())];
                for part in parts {
                    let mut next = Vec::new();
                    for (at, caps) in states {
                        self.ends(part, text, at, &caps, &mut next);
                        if next.len() > 4096 {
                            break;
                        }
                    }
                    states = next;
                    if states.is_empty() {
                        break;
                    }
                }
                out.extend(states);
            }
            Node::Alt(arms) => {
                for arm in arms {
                    self.ends(arm, text, pos, caps, out);
                }
            }
            Node::Repeat { node, min, max } => {
                self.repeat_ends(node, text, pos, caps, *min, *max, 0, out);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn repeat_ends(
        &self,
        node: &Node,
        text: &[char],
        pos: usize,
        caps: &[Option<(usize, usize)>],
        min: usize,
        max: Option<usize>,
        done: usize,
        out: &mut Ends,
    ) {
        // Greedy: try one more repetition before accepting this count.
        if max.is_none_or(|m| done < m) && done < text.len() + 1 {
            let mut more = Vec::new();
            self.ends(node, text, pos, caps, &mut more);
            for (next, caps) in more {
                if next == pos && done >= min {
                    continue;
                }
                self.repeat_ends(node, text, next, &caps, min, max, done + 1, out);
                if out.len() > 4096 {
                    return;
                }
            }
        }
        if done >= min {
            out.push((pos, caps.to_vec()));
        }
    }
}

/// Substitute `\1`…`\9` in `template` with the captures of `m`.
pub fn expand(template: &str, text: &str, m: &Match) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut iter = template.chars().peekable();
    while let Some(c) = iter.next() {
        if c == '\\' {
            match iter.peek().copied() {
                Some(d @ '0'..='9') => {
                    iter.next();
                    let index = d.to_digit(10).unwrap_or(0) as usize;
                    if let Some(Some((a, b))) = m.captures.get(index)
                        && *a <= *b
                        && *b <= chars.len()
                    {
                        out.extend(&chars[*a..*b]);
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
    fn plan9_group_spelling() {
        let r = Regex::compile("\\(ab\\)*c").unwrap();
        assert!(r.full_match("ababc").is_some());
    }
}
