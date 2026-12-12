//! Plan 9 `regexp(6)` for `grep` and `sed`: a Thompson NFA run as a Pike
//! VM, so a hostile pattern cannot blow the stack or the clock.
//!
//! `.` is any rune but newline, `*` `+` `?` repeat, `[...]` is a class
//! with `^` negation and ranges, `(...)` captures (nine groups), `|`
//! alternates, `^` and `$` anchor to a line, and `\n` `\t` are the usual
//! escapes.  Matching is leftmost-longest, as `regexp(2)` is.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegexError {
    Unexpected(char),
    Unclosed(char),
    EmptyClass,
    InvalidRange(char, char),
    TooManyGroups,
}

impl fmt::Display for RegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unexpected(ch) => write!(f, "unexpected '{ch}'"),
            Self::Unclosed(ch) => write!(f, "unclosed '{ch}'"),
            Self::EmptyClass => write!(f, "empty character class"),
            Self::InvalidRange(start, end) => write!(f, "invalid range '{start}-{end}'"),
            Self::TooManyGroups => write!(f, "more than 9 capture groups"),
        }
    }
}

impl std::error::Error for RegexError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClassSpec {
    ranges: Vec<(char, char)>,
    negated: bool,
}

impl ClassSpec {
    fn matches(&self, ch: char) -> bool {
        self.ranges.iter().any(|(start, end)| (*start..=*end).contains(&ch)) != self.negated
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Empty,
    Literal(char),
    Any,
    Class(ClassSpec),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: usize, max: Option<usize> },
    Group(Box<Node>, usize),
    Start,
    End,
}

#[derive(Clone, Debug)]
enum Inst {
    Char(char),
    Any,
    Class(usize),
    Split(usize, usize),
    Jmp(usize),
    Save(usize),
    AssertStart,
    AssertEnd,
    Match,
}

const HOLE: usize = usize::MAX;

struct Frag {
    start: usize,
    holes: Vec<usize>,
}

struct Compiler {
    prog: Vec<Inst>,
    classes: Vec<ClassSpec>,
}

impl Compiler {
    fn emit(&mut self, inst: Inst) -> usize {
        self.prog.push(inst);
        self.prog.len() - 1
    }

    fn patch(&mut self, hole: usize, target: usize) {
        match &mut self.prog[hole] {
            Inst::Split(_, second) if *second == HOLE => *second = target,
            Inst::Jmp(slot) if *slot == HOLE => *slot = target,
            other => panic!("bad hole at {hole}: {other:?}"),
        }
    }

    fn compile(&mut self, node: &Node) -> Frag {
        match node {
            Node::Empty => Frag { start: self.prog.len(), holes: Vec::new() },
            Node::Literal(ch) => Frag { start: self.emit(Inst::Char(*ch)), holes: Vec::new() },
            Node::Any => Frag { start: self.emit(Inst::Any), holes: Vec::new() },
            Node::Class(spec) => {
                self.classes.push(spec.clone());
                Frag { start: self.emit(Inst::Class(self.classes.len() - 1)), holes: Vec::new() }
            }
            Node::Start => Frag { start: self.emit(Inst::AssertStart), holes: Vec::new() },
            Node::End => Frag { start: self.emit(Inst::AssertEnd), holes: Vec::new() },
            Node::Concat(nodes) => {
                let mut iter = nodes.iter();
                let Some(first) = iter.next() else {
                    return Frag { start: self.prog.len(), holes: Vec::new() };
                };
                let mut accumulated = self.compile(first);
                for node in iter {
                    let next = self.compile(node);
                    for hole in accumulated.holes.drain(..) {
                        self.patch(hole, next.start);
                    }
                    accumulated = Frag { start: accumulated.start, holes: next.holes };
                }
                accumulated
            }
            Node::Alt(branches) => {
                let mut starts = Vec::new();
                let mut holes = Vec::new();
                let mut splits = Vec::new();
                for branch in branches.iter().take(branches.len().saturating_sub(1)) {
                    let split = self.emit(Inst::Split(self.prog.len() + 1, HOLE));
                    splits.push(split);
                    starts.push(self.prog.len());
                    let frag = self.compile(branch);
                    let jump = self.emit(Inst::Jmp(HOLE));
                    holes.push(jump);
                    holes.extend(frag.holes);
                }
                if let Some(last) = branches.last() {
                    starts.push(self.prog.len());
                    let frag = self.compile(last);
                    holes.extend(frag.holes);
                }
                for (index, split) in splits.iter().enumerate() {
                    self.patch(*split, starts[index + 1]);
                }
                let end = self.prog.len();
                for hole in holes {
                    self.patch(hole, end);
                }
                let start = splits
                    .first()
                    .copied()
                    .unwrap_or_else(|| starts.first().copied().unwrap_or(self.prog.len()));
                Frag { start, holes: Vec::new() }
            }
            Node::Group(inner, index) => {
                let open = self.emit(Inst::Save(2 * index));
                let frag = self.compile(inner);
                let close = self.emit(Inst::Save(2 * index + 1));
                for hole in frag.holes {
                    self.patch(hole, close);
                }
                Frag { start: open, holes: Vec::new() }
            }
            Node::Repeat { node, min, max } => match (min, max) {
                (0, Some(0)) => Frag { start: self.prog.len(), holes: Vec::new() },
                (0, None) => {
                    let body_start = self.prog.len() + 1;
                    let split = self.emit(Inst::Split(body_start, HOLE));
                    let body = self.compile(node);
                    let jump = self.emit(Inst::Jmp(split));
                    for hole in body.holes {
                        self.patch(hole, jump);
                    }
                    Frag { start: split, holes: vec![split] }
                }
                (1, None) => {
                    let body = self.compile(node);
                    let split = self.emit(Inst::Split(body.start, HOLE));
                    for hole in body.holes {
                        self.patch(hole, split);
                    }
                    Frag { start: body.start, holes: vec![split] }
                }
                (0, Some(1)) => {
                    let body_start = self.prog.len() + 1;
                    let split = self.emit(Inst::Split(body_start, HOLE));
                    let body = self.compile(node);
                    let end = self.prog.len();
                    for hole in body.holes {
                        self.patch(hole, end);
                    }
                    Frag { start: split, holes: vec![split] }
                }
                _ => panic!("parser only builds *, + and ?"),
            },
        }
    }
}

struct Parser {
    chars: Vec<char>,
    position: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.position).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.position += 1;
        Some(ch)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn parse_alt(&mut self) -> Result<Node, RegexError> {
        let mut branches = vec![self.parse_concat()?];
        while self.eat('|') {
            branches.push(self.parse_concat()?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().expect("one branch")
        } else {
            Node::Alt(branches)
        })
    }

    fn parse_concat(&mut self) -> Result<Node, RegexError> {
        let mut nodes = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            nodes.push(self.parse_repeat()?);
        }
        Ok(match nodes.len() {
            0 => Node::Empty,
            1 => nodes.pop().expect("one node"),
            _ => Node::Concat(nodes),
        })
    }

    fn parse_repeat(&mut self) -> Result<Node, RegexError> {
        let mut node = self.parse_atom()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.position += 1;
                    node = Node::Repeat { node: Box::new(node), min: 0, max: None };
                }
                Some('+') => {
                    self.position += 1;
                    node = Node::Repeat { node: Box::new(node), min: 1, max: None };
                }
                Some('?') => {
                    self.position += 1;
                    node = Node::Repeat { node: Box::new(node), min: 0, max: Some(1) };
                }
                _ => break,
            }
        }
        Ok(node)
    }

    fn parse_atom(&mut self) -> Result<Node, RegexError> {
        let Some(ch) = self.next() else {
            return Ok(Node::Empty);
        };
        match ch {
            '(' => {
                self.groups += 1;
                if self.groups > 9 {
                    return Err(RegexError::TooManyGroups);
                }
                let index = self.groups;
                let inner = self.parse_alt()?;
                if !self.eat(')') {
                    return Err(RegexError::Unclosed('('));
                }
                Ok(Node::Group(Box::new(inner), index))
            }
            '[' => self.parse_class(),
            '.' => Ok(Node::Any),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '\\' => {
                let escaped = self.next().ok_or(RegexError::Unclosed('\\'))?;
                Ok(Node::Literal(match escaped {
                    'n' => '\n',
                    't' => '\t',
                    other => other,
                }))
            }
            ')' => Err(RegexError::Unexpected(')')),
            other => Ok(Node::Literal(other)),
        }
    }

    fn parse_class(&mut self) -> Result<Node, RegexError> {
        let negated = self.eat('^');
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let Some(ch) = self.next() else {
                return Err(RegexError::Unclosed('['));
            };
            if ch == ']' && !first {
                break;
            }
            first = false;
            let start = self.class_char(ch)?;
            if self.peek() == Some('-')
                && self.chars.get(self.position + 1).copied().is_some_and(|next| next != ']')
            {
                self.position += 1;
                let Some(end_char) = self.next() else {
                    return Err(RegexError::Unclosed('['));
                };
                let end = self.class_char(end_char)?;
                if start > end {
                    return Err(RegexError::InvalidRange(start, end));
                }
                ranges.push((start, end));
            } else {
                ranges.push((start, start));
            }
        }
        if ranges.is_empty() {
            return Err(RegexError::EmptyClass);
        }
        Ok(Node::Class(ClassSpec { ranges, negated }))
    }

    fn class_char(&mut self, ch: char) -> Result<char, RegexError> {
        if ch != '\\' {
            return Ok(ch);
        }
        let escaped = self.next().ok_or(RegexError::Unclosed('\\'))?;
        Ok(match escaped {
            'n' => '\n',
            't' => '\t',
            other => other,
        })
    }
}

/// A compiled regular expression.
#[derive(Clone, Debug)]
pub struct Regex {
    program: Vec<Inst>,
    classes: Vec<ClassSpec>,
    groups: usize,
    pattern: String,
}

/// One match: its byte range and its captures' (group 0 is the whole).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub captures: Vec<Option<(usize, usize)>>,
}

impl Regex {
    pub fn new(pattern: &str) -> Result<Regex, RegexError> {
        let mut parser = Parser { chars: pattern.chars().collect(), position: 0, groups: 0 };
        let root = parser.parse_alt()?;
        if let Some(ch) = parser.peek() {
            return Err(RegexError::Unexpected(ch));
        }
        let mut compiler = Compiler { prog: Vec::new(), classes: Vec::new() };
        compiler.emit(Inst::Save(0));
        let frag = compiler.compile(&root);
        let close = compiler.emit(Inst::Save(1));
        for hole in frag.holes {
            compiler.patch(hole, close);
        }
        compiler.emit(Inst::Match);
        Ok(Regex {
            program: compiler.prog,
            classes: compiler.classes,
            groups: parser.groups,
            pattern: pattern.to_owned(),
        })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// The leftmost-longest match beginning at or after `from`.
    pub fn find(&self, text: &str, from: usize) -> Option<Match> {
        if from > text.len() || !text.is_char_boundary(from) {
            return None;
        }
        let mut best: Option<Vec<usize>> = None;
        let mut seen = vec![0u64; self.program.len()];
        let mut generation = 0u64;
        let mut clist: Vec<Thread> = Vec::new();
        let mut position = from;

        loop {
            if best.is_none() {
                generation += 1;
                let mut caps = vec![HOLE; 2 * (self.groups + 1)];
                self.add(
                    &mut clist, 0, &mut caps, text, position, &mut seen, generation, &mut best,
                );
            }
            if clist.is_empty() {
                if position >= text.len() {
                    break;
                }
                let advance = text[position..].chars().next().expect("in range").len_utf8();
                position += advance;
                continue;
            }
            if position >= text.len() {
                break;
            }
            let ch = text[position..].chars().next().expect("in range");
            let next_position = position + ch.len_utf8();
            generation += 1;
            let mut nlist = Vec::new();
            for thread in clist.drain(..) {
                let consumes = match &self.program[thread.pc] {
                    Inst::Char(expected) => *expected == ch,
                    Inst::Any => ch != '\n',
                    Inst::Class(index) => self.classes[*index].matches(ch),
                    _ => false,
                };
                if consumes {
                    let mut captures = thread.captures;
                    self.add(
                        &mut nlist,
                        thread.pc + 1,
                        &mut captures,
                        text,
                        next_position,
                        &mut seen,
                        generation,
                        &mut best,
                    );
                }
            }
            clist = nlist;
            position = next_position;
        }

        best.map(|caps| {
            let captures = (0..=self.groups)
                .map(|group| {
                    let begin = caps[2 * group];
                    let finish = caps[2 * group + 1];
                    if begin == HOLE || finish == HOLE { None } else { Some((begin, finish)) }
                })
                .collect();
            Match { start: caps[0], end: caps[1], captures }
        })
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find(text, 0).is_some()
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &self,
        list: &mut Vec<Thread>,
        pc: usize,
        caps: &mut Vec<usize>,
        text: &str,
        position: usize,
        seen: &mut [u64],
        generation: u64,
        best: &mut Option<Vec<usize>>,
    ) {
        if pc >= self.program.len() || seen[pc] == generation {
            return;
        }
        seen[pc] = generation;
        match &self.program[pc] {
            Inst::Jmp(target) => {
                self.add(list, *target, caps, text, position, seen, generation, best);
            }
            Inst::Split(first, second) => {
                self.add(list, *first, caps, text, position, seen, generation, best);
                self.add(list, *second, caps, text, position, seen, generation, best);
            }
            Inst::Save(slot) => {
                let previous = caps[*slot];
                caps[*slot] = position;
                self.add(list, pc + 1, caps, text, position, seen, generation, best);
                caps[*slot] = previous;
            }
            Inst::AssertStart => {
                if position == 0 || text.as_bytes()[position - 1] == b'\n' {
                    self.add(list, pc + 1, caps, text, position, seen, generation, best);
                }
            }
            Inst::AssertEnd => {
                if position == text.len() || text.as_bytes()[position] == b'\n' {
                    self.add(list, pc + 1, caps, text, position, seen, generation, best);
                }
            }
            Inst::Match => {
                if caps[0] != HOLE && caps[1] != HOLE {
                    let better = match best {
                        None => true,
                        Some(existing) => {
                            caps[0] < existing[0]
                                || (caps[0] == existing[0] && caps[1] >= existing[1])
                        }
                    };
                    if better {
                        *best = Some(caps.clone());
                    }
                }
            }
            Inst::Char(_) | Inst::Any | Inst::Class(_) => {
                list.push(Thread { pc, captures: caps.clone() });
            }
        }
    }
}

#[derive(Clone, Debug)]
struct Thread {
    pc: usize,
    captures: Vec<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(pattern: &str, text: &str) -> Option<(usize, usize)> {
        Regex::new(pattern).unwrap().find(text, 0).map(|m| (m.start, m.end))
    }

    #[test]
    fn literals_wildcards_and_anchors() {
        assert_eq!(find("abc", "xxabcxx"), Some((2, 5)));
        assert_eq!(find("a.c", "abc"), Some((0, 3)));
        assert_eq!(find("a.c", "a\nc"), None);
        assert_eq!(find("^ab", "abc"), Some((0, 2)));
        assert_eq!(find("^ab", "cab"), None);
        assert_eq!(find("bc$", "abc"), Some((1, 3)));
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
    }

    #[test]
    fn captures_are_grouped() {
        let m = Regex::new("(a+)(b+)").unwrap().find("xaaabb", 0).unwrap();
        assert_eq!((m.start, m.end), (1, 6));
        assert_eq!(m.captures[0], Some((1, 6)));
        assert_eq!(m.captures[1], Some((1, 4)));
        assert_eq!(m.captures[2], Some((4, 6)));
    }

    #[test]
    fn leftmost_longest_wins() {
        assert_eq!(find("a*", "aaa"), Some((0, 3)));
        assert_eq!(find("a|ab", "ab"), Some((0, 2)));
        assert_eq!(find("(ab|a)", "ab"), Some((0, 2)));
    }

    #[test]
    fn bad_patterns_are_named() {
        assert_eq!(Regex::new("(").unwrap_err(), RegexError::Unclosed('('));
        assert_eq!(Regex::new("[").unwrap_err(), RegexError::Unclosed('['));
        assert_eq!(Regex::new("a)").unwrap_err(), RegexError::Unexpected(')'));
        assert_eq!(Regex::new("[z-a]").unwrap_err(), RegexError::InvalidRange('z', 'a'));
        assert_eq!(Regex::new("[]").unwrap_err(), RegexError::Unclosed('['));
        assert_eq!(
            Regex::new("(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)").unwrap_err(),
            RegexError::TooManyGroups
        );
    }
}
