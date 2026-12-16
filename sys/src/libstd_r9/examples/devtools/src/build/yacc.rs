//! `yacc` — a classic yacc reading `%token`, `%left`/`%right`, `%union`,
//! `%type`, `%%` rules with typed and mid-rule actions and the `error`
//! token, computing LALR(1) tables (canonical LR(1) states merged by core)
//! and writing `y.tab.c` (yaccpar conventions and error recovery), and on
//! request `y.tab.h` (-d), `y.output` (-v) and `y.tab.rs` (-R).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;

/// Associativity of a precedence level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assoc {
    Left,
    Right,
    Nonassoc,
}

/// A grammar symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sym {
    Term(usize),
    Nonterm(usize),
}

/// One production; production 0 is the augmented start.
#[derive(Clone, Debug)]
pub struct Production {
    pub lhs: usize,
    pub rhs: Vec<Sym>,
    pub action: Option<String>,
    pub precedence: Option<usize>,
    /// The action as C, `$$`/`$n` resolved to typed stack slots.
    pub code: Option<String>,
}

/// One terminal as the grammar declares it.
#[derive(Clone, Debug)]
pub struct TokenDef {
    pub name: String,
    pub external: i32,
    pub precedence: Option<(u8, Assoc)>,
}

/// A complete grammar.
#[derive(Clone, Debug)]
pub struct Grammar {
    pub prologue: String,
    pub union_body: Option<String>,
    pub tokens: Vec<TokenDef>,
    pub nonterminals: Vec<String>,
    pub productions: Vec<Production>,
    pub start: usize,
    pub epilogue: String,
    pub warnings: Vec<String>,
    /// `<tag>` of each typed token or nonterminal (`%token <t>`, `%type <t>`).
    pub types: HashMap<String, String>,
}

/// A parse-table entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Error,
    Shift(usize),
    Reduce(usize),
    Accept,
}

impl Action {
    pub fn encode(self) -> i32 {
        match self {
            Action::Error => 0,
            Action::Shift(state) => state as i32 + 1,
            Action::Reduce(prod) => -(prod as i32 + 1),
            Action::Accept => i32::MAX,
        }
    }

    pub fn decode(value: i32) -> Action {
        if value == i32::MAX {
            Action::Accept
        } else if value > 0 {
            Action::Shift(value as usize - 1)
        } else if value < 0 {
            Action::Reduce((-value) as usize - 1)
        } else {
            Action::Error
        }
    }
}

/// The generated tables.
#[derive(Clone, Debug)]
pub struct Tables {
    pub action: Vec<Vec<Action>>,
    pub goto: Vec<Vec<Option<usize>>>,
    pub productions: Vec<Production>,
    pub terminals: Vec<String>,
    pub externals: Vec<i32>,
    pub nonterminals: Vec<String>,
    pub start_state: usize,
    pub conflicts: Vec<String>,
    token_lookup: HashMap<String, usize>,
}

/// What a table-driven parse did.
#[derive(Clone, Debug, Default)]
pub struct ParseResult {
    pub accepted: bool,
    pub reductions: Vec<usize>,
    pub steps: usize,
    /// Where the first syntax error was seen.
    pub error_at: Option<usize>,
    /// Syntax errors reported (`yynerrs`).
    pub errors: usize,
    /// Tokens recovery threw away.
    pub discarded: Vec<usize>,
}

impl Tables {
    pub fn token(&self, name: &str) -> Option<usize> {
        if name == "$end" || name == "EOF" || name == "0" {
            return Some(0);
        }
        self.token_lookup.get(name).copied().or_else(|| {
            let trimmed = name.trim_matches('\'').trim_matches('"');
            self.token_lookup.get(trimmed).copied()
        })
    }

    pub fn terminal_name(&self, index: usize) -> &str {
        self.terminals.get(index).map(String::as_str).unwrap_or("$unknown")
    }

    /// Drive the table over internal terminal indices; value 0 = end.
    /// A syntax error recovers as Harvey's yaccpar does: report it once,
    /// pop to a state that shifts `error`, then discard tokens until three
    /// shift in a row.
    pub fn parse(&self, tokens: &[usize]) -> ParseResult {
        let mut result = ParseResult::default();
        let mut states = vec![0usize];
        let mut lookahead: Option<usize> = None;
        let mut errflag = 0u8;
        let mut at = 0;
        let error = self.token_lookup.get("error").copied();
        let limit = tokens.len() * 16 + 64;
        loop {
            result.steps += 1;
            if result.steps > limit {
                result.error_at.get_or_insert(at);
                return result;
            }
            let state = *states.last().unwrap_or(&0);
            let la = *lookahead.get_or_insert_with(|| {
                let token = tokens.get(at).copied().unwrap_or(0);
                at += 1;
                token
            });
            let action = self
                .action
                .get(state)
                .and_then(|row| row.get(la))
                .copied()
                .unwrap_or(Action::Error);
            match action {
                Action::Shift(next) => {
                    states.push(next);
                    lookahead = None;
                    errflag = errflag.saturating_sub(1);
                }
                Action::Reduce(prod) => {
                    let production = &self.productions[prod];
                    states.truncate(states.len().saturating_sub(production.rhs.len()));
                    let state = *states.last().unwrap_or(&0);
                    let next = self
                        .goto
                        .get(state)
                        .and_then(|row| row.get(production.lhs))
                        .copied()
                        .flatten();
                    let Some(next) = next else {
                        result.error_at.get_or_insert(at.saturating_sub(1));
                        return result;
                    };
                    states.push(next);
                    result.reductions.push(prod);
                }
                Action::Accept => {
                    result.accepted = true;
                    return result;
                }
                Action::Error => {
                    if errflag == 3 {
                        if la == 0 {
                            return result;
                        }
                        result.discarded.push(la);
                        lookahead = None;
                        continue;
                    }
                    if errflag == 0 {
                        result.errors += 1;
                        result.error_at.get_or_insert(at.saturating_sub(1));
                    }
                    errflag = 3;
                    let shift = error.and_then(|error| {
                        while let Some(&state) = states.last() {
                            if let Some(Action::Shift(next)) =
                                self.action.get(state).and_then(|row| row.get(error)).copied()
                            {
                                return Some(next);
                            }
                            states.pop();
                        }
                        None
                    });
                    match shift {
                        Some(next) => states.push(next),
                        None => return result,
                    }
                }
            }
        }
    }
}

struct Cursor<'a> {
    chars: Vec<char>,
    at: usize,
    _text: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Cursor<'a> {
        Cursor { chars: text.chars().collect(), at: 0, _text: text }
    }

    fn eof(&self) -> bool {
        self.at >= self.chars.len()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn starts(&self, s: &str) -> bool {
        let mut i = self.at;
        for c in s.chars() {
            if self.chars.get(i) != Some(&c) {
                return false;
            }
            i += 1;
        }
        true
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn skip_space(&mut self) {
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.at += 1;
            }
            if self.starts("/*") {
                self.at += 2;
                while !self.eof() && !self.starts("*/") {
                    self.at += 1;
                }
                self.at = (self.at + 2).min(self.chars.len());
            } else if self.starts("//") {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
    }

    fn line_end(&self) -> usize {
        let mut i = self.at;
        while i < self.chars.len() && self.chars[i] != '\n' {
            i += 1;
        }
        i
    }

    fn rest_of_line(&mut self) -> String {
        let end = self.line_end();
        let text: String = self.chars[self.at..end].iter().collect();
        self.at = end;
        text
    }

    fn word(&mut self) -> Option<String> {
        self.skip_space();
        if !self.peek().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '.' || c == '$')
        {
            return None;
        }
        let start = self.at;
        while self.peek().is_some_and(|c| {
            c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$' || c == '-'
        }) {
            self.at += 1;
        }
        Some(self.chars[start..self.at].iter().collect())
    }

    fn char_literal(&mut self) -> Option<(char, String)> {
        self.skip_space();
        if self.peek() != Some('\'') {
            return None;
        }
        let start = self.at;
        self.at += 1;
        let value = if self.peek() == Some('\\') {
            self.at += 1;
            match self.bump()? {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                c => c,
            }
        } else {
            self.bump()?
        };
        if self.peek() != Some('\'') {
            return None;
        }
        self.at += 1;
        Some((value, self.chars[start..self.at].iter().collect()))
    }

    fn string_literal(&mut self) -> Option<String> {
        self.skip_space();
        if self.peek() != Some('"') {
            return None;
        }
        self.at += 1;
        let mut out = String::new();
        while let Some(c) = self.bump() {
            if c == '"' {
                return Some(out);
            }
            if c == '\\' {
                if let Some(n) = self.bump() {
                    out.push(match n {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '\0' => '\0',
                        c => c,
                    });
                }
            } else {
                out.push(c);
            }
        }
        None
    }

    fn balanced(&mut self, open: char, close: char) -> Option<String> {
        if self.peek() != Some(open) {
            return None;
        }
        self.at += 1;
        let start = self.at;
        let mut depth = 1;
        let mut state = 0u8;
        while let Some(c) = self.bump() {
            match state {
                0 => {
                    if c == '"' || c == '\'' {
                        state = c as u8;
                    } else if c == '/' && self.peek() == Some('*') {
                        self.at += 1;
                        state = 2;
                    } else if c == open {
                        depth += 1;
                    } else if c == close {
                        depth -= 1;
                        if depth == 0 {
                            let end = self.at - 1;
                            return Some(self.chars[start..end].iter().collect());
                        }
                    }
                }
                2 => {
                    if c == '*' && self.peek() == Some('/') {
                        self.at += 1;
                        state = 0;
                    }
                }
                quote => {
                    if c == '\\' {
                        self.at += 1;
                    } else if c as u8 == quote {
                        state = 0;
                    }
                }
            }
        }
        None
    }
}

impl Grammar {
    pub fn parse(text: &str) -> Result<Grammar, String> {
        let mut cursor = Cursor::new(text);
        let mut prologue = String::new();
        let mut union_body = None;
        let mut tokens: Vec<TokenDef> =
            vec![TokenDef { name: "$end".to_string(), external: 0, precedence: None }];
        let mut token_index: HashMap<String, usize> = HashMap::from([("$end".to_string(), 0)]);
        let mut precedence_level = 0u8;
        let mut start_name: Option<String> = None;
        let mut warnings = Vec::new();
        let mut types: HashMap<String, String> = HashMap::new();

        // Declarations.
        loop {
            cursor.skip_space();
            if cursor.eof() {
                return Err("missing %%; no rules".to_string());
            }
            if cursor.starts("%%") {
                cursor.at += 2;
                break;
            }
            if cursor.starts("%{") {
                cursor.at += 2;
                let start = cursor.at;
                while !cursor.eof() && !cursor.starts("%}") {
                    cursor.at += 1;
                }
                prologue.push_str(&cursor.chars[start..cursor.at].iter().collect::<String>());
                cursor.at = (cursor.at + 2).min(cursor.chars.len());
                continue;
            }
            if cursor.peek() == Some('%') {
                cursor.at += 1;
                let directive = cursor.word().unwrap_or_default();
                match directive.as_str() {
                    "token" => {
                        let mut line = cursor.rest_of_line();
                        let tag = take_tag(&mut line);
                        for word in line.split(|c: char| c.is_whitespace() || c == ',') {
                            let word = word.trim();
                            if word.is_empty() {
                                continue;
                            }
                            declare_token(word, None, &mut tokens, &mut token_index, &mut warnings);
                            if let Some(tag) = &tag {
                                types.insert(word.to_string(), tag.clone());
                            }
                        }
                    }
                    "left" | "right" | "nonassoc" => {
                        precedence_level = precedence_level.saturating_add(1);
                        let assoc = match directive.as_str() {
                            "left" => Assoc::Left,
                            "right" => Assoc::Right,
                            _ => Assoc::Nonassoc,
                        };
                        let mut line = cursor.rest_of_line();
                        let tag = take_tag(&mut line);
                        for word in line.split(|c: char| c.is_whitespace() || c == ',') {
                            let word = word.trim();
                            if word.is_empty() {
                                continue;
                            }
                            declare_token(
                                word,
                                Some((precedence_level, assoc)),
                                &mut tokens,
                                &mut token_index,
                                &mut warnings,
                            );
                            if let Some(tag) = &tag {
                                types.insert(word.to_string(), tag.clone());
                            }
                        }
                    }
                    "start" => start_name = cursor.word(),
                    "union" => {
                        cursor.skip_space();
                        union_body = cursor.balanced('{', '}');
                    }
                    "type" => {
                        let mut line = cursor.rest_of_line();
                        let Some(tag) = take_tag(&mut line) else {
                            return Err("bad syntax in %type".to_string());
                        };
                        for word in line.split(|c: char| c.is_whitespace() || c == ',') {
                            let word = word.trim();
                            if word.is_empty() {
                                continue;
                            }
                            if let Some(old) = types.get(word)
                                && old != &tag
                            {
                                return Err(format!("type redeclaration of {word}"));
                            }
                            types.insert(word.to_string(), tag.clone());
                        }
                    }
                    "expect" | "pure" | "locations" | "name" | "define" => {
                        cursor.rest_of_line();
                    }
                    _ => {
                        cursor.rest_of_line();
                    }
                }
                continue;
            }
            // C declaration outside %{ %}: keep it in the prologue.
            let line = cursor.rest_of_line();
            prologue.push_str(&line);
            prologue.push('\n');
        }

        // Rules.
        let mut lhs_names: BTreeSet<String> = BTreeSet::new();
        let mut first_lhs: Option<String> = None;
        struct RawRule {
            lhs: String,
            rhs: Vec<String>,
            action: Option<String>,
            prec: Option<String>,
            /// The rule symbols an action can see as `$1`...: for a mid-rule
            /// action those before it, for the rule's own its whole right side.
            visible: Vec<String>,
            /// The rule whose `$$` this action sets (a mid-rule one sets its own).
            owner: String,
        }
        enum Item {
            Sym(String),
            Act(String),
        }
        let mut raw_rules: Vec<RawRule> = Vec::new();
        let mut mid_rules = 0usize;
        loop {
            cursor.skip_space();
            if cursor.eof() {
                break;
            }
            if cursor.starts("%%") {
                cursor.at += 2;
                break;
            }
            let Some(lhs) = cursor.word() else {
                return Err("expected a rule name".to_string());
            };
            first_lhs.get_or_insert_with(|| lhs.clone());
            lhs_names.insert(lhs.clone());
            cursor.skip_space();
            if cursor.bump() != Some(':') {
                return Err(format!("expected : after {lhs}"));
            }
            loop {
                let mut items: Vec<Item> = Vec::new();
                let mut prec: Option<String> = None;
                let mut ended = None;
                loop {
                    cursor.skip_space();
                    if cursor.eof() {
                        break;
                    }
                    match cursor.peek().unwrap() {
                        c @ ('|' | ';') => {
                            cursor.at += 1;
                            ended = Some(c);
                            break;
                        }
                        '{' => {
                            if let Some(action) = cursor.balanced('{', '}') {
                                items.push(Item::Act(action));
                            }
                            continue;
                        }
                        '%' => {
                            cursor.at += 1;
                            let directive = cursor.word().unwrap_or_default();
                            if directive == "prec" {
                                prec = cursor
                                    .word()
                                    .or_else(|| cursor.char_literal().map(|(_, raw)| raw));
                            }
                            continue;
                        }
                        '\'' => {
                            if let Some((_, raw)) = cursor.char_literal() {
                                items.push(Item::Sym(raw));
                            } else {
                                return Err("bad character literal".to_string());
                            }
                        }
                        '"' => {
                            if let Some(text) = cursor.string_literal() {
                                items.push(Item::Sym(format!("\"{text}\"")));
                            }
                        }
                        _ => {
                            let save = cursor.at;
                            if let Some(word) = cursor.word() {
                                // `name :` starts the next rule (yacc's C_IDENTIFIER).
                                cursor.skip_space();
                                if cursor.peek() == Some(':') {
                                    cursor.at = save;
                                    break;
                                }
                                items.push(Item::Sym(word));
                            } else {
                                let c = cursor.bump().unwrap_or(' ');
                                return Err(format!("unexpected {c} in a rule"));
                            }
                        }
                    }
                }
                let action = match items.last() {
                    Some(Item::Act(_)) => match items.pop() {
                        Some(Item::Act(action)) => Some(action),
                        _ => None,
                    },
                    _ => None,
                };
                let mut rhs = Vec::new();
                for item in items {
                    match item {
                        Item::Sym(name) => rhs.push(name),
                        Item::Act(code) => {
                            mid_rules += 1;
                            let name = format!("$${mid_rules}");
                            lhs_names.insert(name.clone());
                            raw_rules.push(RawRule {
                                lhs: name.clone(),
                                rhs: Vec::new(),
                                action: Some(code),
                                prec: None,
                                visible: rhs.clone(),
                                owner: name.clone(),
                            });
                            rhs.push(name);
                        }
                    }
                }
                raw_rules.push(RawRule {
                    lhs: lhs.clone(),
                    visible: rhs.clone(),
                    rhs,
                    action,
                    prec,
                    owner: lhs.clone(),
                });
                if ended != Some('|') {
                    break;
                }
            }
        }
        let epilogue: String = cursor.chars[cursor.at..].iter().collect();

        // Nonterminals: the start first, then rule left sides in order.
        let start_name = start_name.or(first_lhs);
        let Some(start_name) = start_name else {
            return Err("grammar has no rules".to_string());
        };
        if !lhs_names.contains(&start_name) {
            return Err(format!("start symbol {start_name} has no rule"));
        }
        let mut nonterminals = vec![format!("$accept"), start_name.clone()];
        for raw in &raw_rules {
            if !nonterminals.contains(&raw.lhs) {
                nonterminals.push(raw.lhs.clone());
            }
        }
        let nt_index: HashMap<String, usize> =
            nonterminals.iter().enumerate().map(|(i, n)| (n.clone(), i)).collect();
        let start = nt_index[&start_name];

        // Tokens: anything used on a right side that is not a left side.
        for rule in &raw_rules {
            for symbol in &rule.rhs {
                if lhs_names.contains(symbol) || symbol.is_empty() {
                    continue;
                }
                declare_token(symbol, None, &mut tokens, &mut token_index, &mut warnings);
            }
            if let Some(prec) = &rule.prec {
                declare_token(prec, None, &mut tokens, &mut token_index, &mut warnings);
            }
        }
        declare_token("error", None, &mut tokens, &mut token_index, &mut warnings);
        // `$end` is terminal 0; the declared tokens follow it.
        let term_index = |name: &str| -> Option<usize> { token_index.get(name).copied() };

        let mut productions = vec![Production {
            lhs: 0,
            rhs: vec![Sym::Nonterm(start)],
            action: None,
            precedence: None,
            code: None,
        }];
        let typed = !types.is_empty();
        for raw in &raw_rules {
            let lhs = nt_index[&raw.lhs];
            let mut rhs = Vec::new();
            for symbol in &raw.rhs {
                if let Some(index) = nt_index.get(symbol) {
                    rhs.push(Sym::Nonterm(*index));
                } else if let Some(index) = term_index(symbol) {
                    rhs.push(Sym::Term(index));
                } else {
                    return Err(format!("unknown symbol {symbol}"));
                }
            }
            let precedence = raw.prec.as_deref().and_then(term_index).or_else(|| {
                rhs.iter().rev().find_map(|sym| match sym {
                    Sym::Term(t) if tokens.get(*t).and_then(|d| d.precedence).is_some() => Some(*t),
                    _ => None,
                })
            });
            let code = match &raw.action {
                Some(action) => Some(translate_action(action, &raw.owner, &raw.visible, &types)?),
                None => {
                    // `default action is reasonable` (yacc.c): $$ = $1 must agree in type.
                    if typed && let Some(lhs_type) = types.get(&raw.lhs) {
                        let Some(first) = raw.rhs.first() else {
                            return Err(format!(
                                "{}: must return a value, since LHS has a type",
                                raw.lhs
                            ));
                        };
                        if types.get(first) != Some(lhs_type) {
                            return Err(format!(
                                "{}: default action causes potential type clash",
                                raw.lhs
                            ));
                        }
                    }
                    None
                }
            };
            productions.push(Production { lhs, rhs, action: raw.action.clone(), precedence, code });
        }

        Ok(Grammar {
            prologue,
            union_body,
            tokens,
            nonterminals,
            productions,
            start,
            epilogue,
            warnings,
            types,
        })
    }

    /// Compute LALR(1) tables: canonical LR(1) states merged by core.
    pub fn tables(&self) -> Result<Tables, String> {
        let nterms = self.tokens.len();
        let nnonterms = self.nonterminals.len();
        let by_lhs = self.by_lhs();
        let nullable = self.nullable();
        let first = self.first_sets(&nullable);

        let first_of_tail = |rhs: &[Sym], at: usize, la: usize| -> BTreeSet<usize> {
            let mut out = BTreeSet::new();
            let mut all_nullable = true;
            for sym in &rhs[at..] {
                match sym {
                    Sym::Term(t) => {
                        out.insert(*t);
                        all_nullable = false;
                        break;
                    }
                    Sym::Nonterm(n) => {
                        for &t in &first[*n] {
                            out.insert(t);
                        }
                        if !nullable[*n] {
                            all_nullable = false;
                            break;
                        }
                    }
                }
            }
            if all_nullable {
                out.insert(la);
            }
            out
        };

        let closure = |seed: BTreeSet<(usize, usize, usize)>| -> BTreeSet<(usize, usize, usize)> {
            let mut items = seed;
            loop {
                let mut added = Vec::new();
                for &(prod, dot, la) in &items {
                    let production = &self.productions[prod];
                    let Some(Sym::Nonterm(n)) = production.rhs.get(dot).copied() else {
                        continue;
                    };
                    let firsts = first_of_tail(&production.rhs, dot + 1, la);
                    for &next in &by_lhs[n] {
                        for &b in &firsts {
                            let item = (next, 0, b);
                            if !items.contains(&item) {
                                added.push(item);
                            }
                        }
                    }
                }
                if added.is_empty() {
                    break;
                }
                for item in added {
                    items.insert(item);
                }
            }
            items
        };

        let mut states: Vec<BTreeSet<(usize, usize, usize)>> = Vec::new();
        let mut state_ids: BTreeMap<Vec<(usize, usize, usize)>, usize> = BTreeMap::new();
        let start = closure(BTreeSet::from([(0, 0, 0)]));
        states.push(start.clone());
        state_ids.insert(start.iter().copied().collect(), 0);
        let mut work = vec![0usize];
        let mut transitions: BTreeMap<(usize, Sym), usize> = BTreeMap::new();
        while let Some(id) = work.pop() {
            let items = states[id].clone();
            let mut symbols = BTreeSet::new();
            for &(prod, dot, _) in &items {
                if let Some(sym) = self.productions[prod].rhs.get(dot).copied() {
                    symbols.insert(sym);
                }
            }
            for symbol in symbols {
                let mut advanced = BTreeSet::new();
                for &(prod, dot, la) in &items {
                    if self.productions[prod].rhs.get(dot).copied() == Some(symbol) {
                        advanced.insert((prod, dot + 1, la));
                    }
                }
                let target = closure(advanced);
                let key: Vec<_> = target.iter().copied().collect();
                let target_id = if let Some(&existing) = state_ids.get(&key) {
                    existing
                } else {
                    let new_id = states.len();
                    states.push(target);
                    state_ids.insert(key, new_id);
                    work.push(new_id);
                    new_id
                };
                transitions.insert((id, symbol), target_id);
            }
        }

        // Merge canonical states that share a core.
        let mut class_of = vec![0usize; states.len()];
        let mut classes: Vec<Vec<usize>> = Vec::new();
        let mut core_ids: HashMap<Vec<(usize, usize)>, usize> = HashMap::new();
        for (id, state) in states.iter().enumerate() {
            let core: Vec<(usize, usize)> = state.iter().map(|&(p, d, _)| (p, d)).collect();
            let class = *core_ids.entry(core).or_insert_with(|| {
                classes.push(Vec::new());
                classes.len() - 1
            });
            class_of[id] = class;
            classes[class].push(id);
        }
        let nstates = classes.len();
        let mut merged_items: Vec<BTreeMap<(usize, usize), BTreeSet<usize>>> =
            vec![BTreeMap::new(); nstates];
        for (class, members) in classes.iter().enumerate() {
            for &member in members {
                for &(prod, dot, la) in &states[member] {
                    merged_items[class].entry((prod, dot)).or_default().insert(la);
                }
            }
        }
        let mut merged_transition: HashMap<(usize, Sym), usize> = HashMap::new();
        for ((from, sym), to) in &transitions {
            merged_transition.insert((class_of[*from], *sym), class_of[*to]);
        }

        let mut action = vec![vec![Action::Error; nterms]; nstates];
        let mut goto = vec![vec![None; nnonterms]; nstates];
        let mut conflicts = Vec::new();
        for state in 0..nstates {
            for (&(prod, dot), lookaheads) in &merged_items[state] {
                let production = &self.productions[prod];
                if let Some(sym) = production.rhs.get(dot).copied() {
                    match sym {
                        Sym::Term(t) => {
                            if let Some(&to) = merged_transition.get(&(state, Sym::Term(t))) {
                                set_action(
                                    &mut action,
                                    &mut conflicts,
                                    self,
                                    state,
                                    t,
                                    Action::Shift(to),
                                    prod,
                                );
                            }
                        }
                        Sym::Nonterm(n) => {
                            if let Some(&to) = merged_transition.get(&(state, Sym::Nonterm(n))) {
                                goto[state][n] = Some(to);
                            }
                        }
                    }
                } else if prod == 0 {
                    for &la in lookaheads {
                        if la == 0 {
                            set_action(
                                &mut action,
                                &mut conflicts,
                                self,
                                state,
                                0,
                                Action::Accept,
                                prod,
                            );
                        }
                    }
                } else {
                    for &la in lookaheads {
                        set_action(
                            &mut action,
                            &mut conflicts,
                            self,
                            state,
                            la,
                            Action::Reduce(prod),
                            prod,
                        );
                    }
                }
            }
        }
        let mut token_lookup = HashMap::new();
        for (index, token) in self.tokens.iter().enumerate() {
            token_lookup.insert(token.name.clone(), index);
            token_lookup.insert(token.name.trim_matches('\'').trim_matches('"').to_string(), index);
        }
        token_lookup.insert("$end".to_string(), 0);
        token_lookup.insert("EOF".to_string(), 0);
        let terminals = self.tokens.iter().map(|t| t.name.clone()).collect();
        let externals = self.tokens.iter().map(|t| t.external).collect();
        Ok(Tables {
            action,
            goto,
            productions: self.productions.clone(),
            terminals,
            externals,
            nonterminals: self.nonterminals.clone(),
            start_state: 0,
            conflicts,
            token_lookup,
        })
    }

    fn by_lhs(&self) -> Vec<Vec<usize>> {
        let mut by_lhs = vec![Vec::new(); self.nonterminals.len()];
        for (index, production) in self.productions.iter().enumerate() {
            by_lhs[production.lhs].push(index);
        }
        by_lhs
    }

    fn nullable(&self) -> Vec<bool> {
        let mut nullable = vec![false; self.nonterminals.len()];
        loop {
            let mut changed = false;
            for production in &self.productions {
                if nullable[production.lhs] {
                    continue;
                }
                if production.rhs.iter().all(|sym| match sym {
                    Sym::Term(_) => false,
                    Sym::Nonterm(n) => nullable[*n],
                }) {
                    nullable[production.lhs] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        nullable
    }

    fn first_sets(&self, nullable: &[bool]) -> Vec<BTreeSet<usize>> {
        let mut first = vec![BTreeSet::new(); self.nonterminals.len()];
        loop {
            let mut changed = false;
            for production in &self.productions {
                let mut all = true;
                for sym in &production.rhs {
                    match sym {
                        Sym::Term(t) => {
                            changed |= first[production.lhs].insert(*t);
                            all = false;
                            break;
                        }
                        Sym::Nonterm(n) => {
                            let add: Vec<usize> = first[*n].iter().copied().collect();
                            for t in add {
                                changed |= first[production.lhs].insert(t);
                            }
                            if !nullable[*n] {
                                all = false;
                                break;
                            }
                        }
                    }
                }
                let _ = all;
            }
            if !changed {
                break;
            }
        }
        first
    }

    pub fn output(&self, tables: &Tables) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "{} terminals, {} nonterminals, {} productions, {} states\n\n",
            tables.terminals.len(),
            tables.nonterminals.len(),
            tables.productions.len(),
            tables.action.len()
        ));
        for (state, row) in tables.action.iter().enumerate() {
            out.push_str(&format!("state {state}:\n"));
            for (term, action) in row.iter().enumerate() {
                if *action != Action::Error {
                    out.push_str(&format!("    {:<12} {action:?}\n", tables.terminal_name(term)));
                }
            }
            for (nonterm, target) in tables.goto[state].iter().enumerate() {
                if let Some(target) = target {
                    out.push_str(&format!(
                        "    {:<12} goto {target}\n",
                        tables.nonterminals[nonterm]
                    ));
                }
            }
        }
        if !tables.conflicts.is_empty() {
            out.push_str("\nconflicts:\n");
            for conflict in &tables.conflicts {
                out.push_str(&format!("  {conflict}\n"));
            }
        }
        out
    }
}

fn set_action(
    action: &mut [Vec<Action>],
    conflicts: &mut Vec<String>,
    grammar: &Grammar,
    state: usize,
    terminal: usize,
    proposed: Action,
    _prod: usize,
) {
    let current = action[state][terminal];
    if current == proposed || current == Action::Error {
        action[state][terminal] = proposed;
        return;
    }
    let resolved = resolve_conflict(grammar, current, proposed, terminal);
    if let Some(resolved) = resolved {
        action[state][terminal] = resolved;
    } else {
        conflicts.push(format!(
            "state {state}, terminal {}: {:?} vs {:?}",
            grammar.tokens.get(terminal).map(|t| t.name.as_str()).unwrap_or("?"),
            current,
            proposed
        ));
        // yacc's default: a shift wins.
        if matches!(proposed, Action::Shift(_)) {
            action[state][terminal] = proposed;
        }
    }
}

fn resolve_conflict(
    grammar: &Grammar,
    current: Action,
    proposed: Action,
    terminal: usize,
) -> Option<Action> {
    let reduce_prod = match (current, proposed) {
        (Action::Shift(_), Action::Reduce(prod)) => prod,
        (Action::Reduce(prod), Action::Shift(_)) => prod,
        _ => return None,
    };
    let token_prec = grammar.tokens.get(terminal).and_then(|t| t.precedence);
    let rule_prec = grammar
        .productions
        .get(reduce_prod)
        .and_then(|p| p.precedence)
        .and_then(|t| grammar.tokens.get(t))
        .and_then(|t| t.precedence);
    let (shift, reduce) =
        if matches!(current, Action::Shift(_)) { (current, proposed) } else { (proposed, current) };
    match (token_prec, rule_prec) {
        (Some((tp, _)), Some((rp, _))) if tp > rp => Some(shift),
        (Some((tp, _)), Some((rp, _))) if tp < rp => Some(reduce),
        (Some((_, assoc)), Some(_)) => match assoc {
            Assoc::Left => Some(reduce),
            Assoc::Right => Some(shift),
            Assoc::Nonassoc => Some(Action::Error),
        },
        _ => None,
    }
}

fn declare_token(
    raw: &str,
    precedence: Option<(u8, Assoc)>,
    tokens: &mut Vec<TokenDef>,
    index: &mut HashMap<String, usize>,
    warnings: &mut Vec<String>,
) {
    if raw == "$end" {
        return;
    }
    let name = raw.to_string();
    if let Some(&existing) = index.get(&name) {
        if precedence.is_some() && tokens[existing].precedence.is_none() {
            tokens[existing].precedence = precedence;
        }
        return;
    }
    let external = if name == "error" {
        256
    } else if name.starts_with('\'') {
        let inner = name.strip_prefix('\'').unwrap_or(&name);
        let inner = inner.strip_suffix('\'').unwrap_or(inner);
        let (c, rest) = char_value(inner);
        if !rest.is_empty() {
            warnings.push(format!("character literal {name} is longer than one character"));
        }
        c
    } else {
        let named = tokens
            .iter()
            .filter(|t| !t.name.starts_with('\'') && t.name != "$end" && t.name != "error")
            .count();
        257 + named as i32
    };
    index.insert(name.clone(), tokens.len());
    tokens.push(TokenDef { name, external, precedence });
}

/// A character constant's value, C escapes and octal included, and the rest.
fn char_value(text: &str) -> (i32, &str) {
    let mut chars = text.chars();
    let Some(c) = chars.next() else {
        return (0, "");
    };
    if c != '\\' {
        return (c as i32, chars.as_str());
    }
    let rest = chars.as_str();
    let octal: String = rest.chars().take(3).take_while(|c| ('0'..='7').contains(c)).collect();
    if !octal.is_empty() {
        return (i32::from_str_radix(&octal, 8).unwrap_or(0), &rest[octal.len()..]);
    }
    let mut chars = rest.chars();
    let value = match chars.next() {
        Some('n') => '\n' as i32,
        Some('t') => '\t' as i32,
        Some('r') => '\r' as i32,
        Some('b') => 8,
        Some('f') => 12,
        Some('v') => 11,
        Some('a') => 7,
        Some(c) => c as i32,
        None => '\\' as i32,
    };
    (value, chars.as_str())
}

fn c_ident(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Grammar {
    fn stype(&self) -> String {
        match &self.union_body {
            Some(body) => format!("typedef union {{{body}}} YYSTYPE;\n"),
            None => "#ifndef\tYYSTYPE\n#define\tYYSTYPE\tint\n#endif\n".to_string(),
        }
    }

    fn token_defines(&self) -> String {
        let mut out = String::new();
        for token in &self.tokens {
            if c_ident(&token.name) && token.name != "error" {
                out.push_str(&format!("#define\t{}\t{}\n", token.name, token.external));
            }
        }
        out
    }

    /// `y.tab.h` (`-d`): the token numbers, YYSTYPE and `yylval`, as Harvey.
    pub fn header(&self, _tables: &Tables) -> String {
        let mut out = String::new();
        if self.union_body.is_some() {
            out.push_str(&self.stype());
            out.push_str("extern\tYYSTYPE\tyylval;\n");
        }
        out.push_str(&self.token_defines());
        out
    }

    /// `y.tab.c`: self-contained like Harvey's, so it includes nothing the
    /// prologue does not (Plan 9 C wants `<u.h>` and `<libc.h>` from it).
    /// The skeleton keeps yaccpar's conventions: `yychar`, `yyerrflag`,
    /// `yynerrs`, `yyclearin`, `yyerrok`, and its error recovery.
    pub fn source(&self, tables: &Tables) -> String {
        self.source_with(tables, None)
    }

    pub fn source_with(&self, tables: &Tables, yydebug: Option<&str>) -> String {
        let mut out = String::new();
        out.push_str("/* generated by devtools yacc */\n");
        if !self.prologue.trim().is_empty() {
            out.push_str(&self.prologue);
            out.push('\n');
        }
        out.push_str(&self.stype());
        out.push_str(&self.token_defines());
        if let Some(level) = yydebug {
            out.push_str(&format!("#define\tyydebug\t{level}\n"));
        }
        let error = error_index(self);
        out.push_str(&format!(
            "#define\tyyclearin\tyychar = -1\n#define\tyyerrok\t\tyyerrflag = 0\n\
             #define\tYYACCEPT\tgoto yyacceptlab\n#define\tYYABORT\t\tgoto yyabortlab\n\
             #define\tYYERROR\t\tgoto yyerrlab\n\
             #ifndef\tYYMAXDEPTH\n#define\tYYMAXDEPTH\t150\n#endif\n\
             #define\tYYEOFCODE\t0\n#define\tYYERRCODE\t{error}\n#define\tYYNTERMS\t{}\n\
             #define\tYYACCEPTACT\t{}\n\n\
             YYSTYPE\tyylval;\nYYSTYPE\tyyval;\nint\tyynerrs = 0;\nint\tyyerrflag = 0;\n\n",
            tables.terminals.len(),
            i32::MAX
        ));
        out.push_str(&format!(
            "static int yyaction[{}][{}] = {{\n",
            tables.action.len(),
            tables.terminals.len()
        ));
        for row in &tables.action {
            out.push_str("  {");
            for action in row {
                out.push_str(&format!("{},", action.encode()));
            }
            out.push_str("},\n");
        }
        out.push_str("};\n\n");
        out.push_str(&format!(
            "static int yygoto[{}][{}] = {{\n",
            tables.goto.len(),
            tables.nonterminals.len()
        ));
        for row in &tables.goto {
            out.push_str("  {");
            for target in row {
                out.push_str(&format!("{},", target.map(|s| s as i32).unwrap_or(-1)));
            }
            out.push_str("},\n");
        }
        out.push_str("};\n\n");
        out.push_str("static int yyr1[] = {\n  ");
        for production in &tables.productions {
            out.push_str(&format!("{},", production.lhs));
        }
        out.push_str("\n};\n");
        out.push_str("static int yyr2[] = {\n  ");
        for production in &tables.productions {
            out.push_str(&format!("{},", production.rhs.len()));
        }
        out.push_str("\n};\n\n");
        // An unknown token maps past the table: a syntax error, not `error`.
        out.push_str("static int\nyyterm(int tok)\n{\n\tif(tok <= 0)\n\t\treturn YYEOFCODE;\n\tswitch(tok){\n");
        for (index, external) in tables.externals.iter().enumerate().skip(1) {
            if index != error {
                out.push_str(&format!("\tcase {external}: return {index};\n"));
            }
        }
        out.push_str("\t}\n\treturn YYNTERMS;\n}\n\n");
        out.push_str(YYPARSE_HEAD);
        for (index, production) in tables.productions.iter().enumerate().skip(1) {
            if let Some(code) = &production.code {
                out.push_str(&format!("\tcase {index}: {{{code}}}\n\t\tbreak;\n"));
            }
        }
        out.push_str(YYPARSE_TAIL);
        if !self.epilogue.trim().is_empty() {
            out.push_str(&self.epilogue);
            out.push('\n');
        }
        out
    }

    /// `y.tab.rs`: deterministic Rust tables a host test can read back.
    pub fn rust(&self, tables: &Tables) -> String {
        let mut out = String::new();
        out.push_str("// generated by devtools yacc; do not edit.\n");
        out.push_str(&format!("pub const YYACCEPT: i32 = {};\n", i32::MAX));
        out.push_str(&format!(
            "pub const YYACTION: [[i32; {}]; {}] = [\n",
            tables.terminals.len(),
            tables.action.len()
        ));
        for row in &tables.action {
            out.push_str("    [");
            for action in row {
                out.push_str(&format!("{},", action.encode()));
            }
            out.push_str("],\n");
        }
        out.push_str("];\n");
        out.push_str(&format!(
            "pub const YYGOTO: [[i32; {}]; {}] = [\n",
            tables.nonterminals.len(),
            tables.goto.len()
        ));
        for row in &tables.goto {
            out.push_str("    [");
            for target in row {
                out.push_str(&format!("{},", target.map(|s| s as i32).unwrap_or(-1)));
            }
            out.push_str("],\n");
        }
        out.push_str("];\n");
        out.push_str("pub const YYR1: &[usize] = &[");
        for production in &tables.productions {
            out.push_str(&format!("{},", production.lhs));
        }
        out.push_str("];\n");
        out.push_str("pub const YYR2: &[usize] = &[");
        for production in &tables.productions {
            out.push_str(&format!("{},", production.rhs.len()));
        }
        out.push_str("];\n");
        out.push_str("pub const YYTOKEN_NAMES: &[&str] = &[");
        for name in &tables.terminals {
            out.push_str(&format!("{name:?},"));
        }
        out.push_str("];\n");
        out.push_str("pub const YYNONTERM_NAMES: &[&str] = &[");
        for name in &tables.nonterminals {
            out.push_str(&format!("{name:?},"));
        }
        out.push_str("];\n");
        out
    }
}

/// yaccpar's driver over the dense tables, up to the action switch.
const YYPARSE_HEAD: &str = "int
yyparse(void)
{
	int yystack[YYMAXDEPTH], sp, act, yyn, yylen, yychar;
	YYSTYPE yyvsp[YYMAXDEPTH];
	static YYSTYPE yyzero;

	sp = 0;
	yystack[0] = 0;
	yyvsp[0] = yyzero;
	yyval = yyzero;
	yychar = -1;
	yynerrs = 0;
	yyerrflag = 0;
	yylen = 0;

yynewstate:
	if(yychar < 0)
		yychar = yyterm(yylex());
	act = yychar < YYNTERMS ? yyaction[yystack[sp]][yychar] : 0;
	if(act == YYACCEPTACT)
		return 0;
	if(act > 0){
		/* shift */
		if(sp + 1 >= YYMAXDEPTH){
			yyerror(\"yacc stack overflow\");
			return 1;
		}
		yystack[++sp] = act - 1;
		yyvsp[sp] = yylval;
		yychar = -1;
		if(yyerrflag > 0)
			yyerrflag--;
		goto yynewstate;
	}
	if(act == 0)
		goto yyerrdetect;

	/* reduction by production yyn */
	yyn = -act - 1;
	yylen = yyr2[yyn];
	yyval = yylen ? yyvsp[sp - yylen + 1] : yyzero;
	switch(yyn){
";

/// The rest of the driver: goto, and yaccpar's three-token error recovery.
const YYPARSE_TAIL: &str = "\t}
	sp -= yylen;
	act = yygoto[yystack[sp]][yyr1[yyn]];
	if(act < 0 || sp + 1 >= YYMAXDEPTH){
		yyerror(\"yacc stack overflow\");
		return 1;
	}
	yystack[++sp] = act;
	yyvsp[sp] = yyval;
	goto yynewstate;

yyerrlab:
	/* YYERROR in an action: drop its right side, then recover quietly */
	sp -= yylen;
	if(yyerrflag == 0)
		yyerrflag = 1;
yyerrdetect:
	switch(yyerrflag){
	case 0:	/* brand new error */
		yyerror(\"syntax error\");
		yynerrs++;
		/* fall through */
	case 1:
	case 2:	/* incompletely recovered error ... try again */
		yyerrflag = 3;
		/* find a state where \"error\" is a legal shift action */
		while(sp >= 0){
			act = yyaction[yystack[sp]][YYERRCODE];
			if(act > 0 && act != YYACCEPTACT){
				yystack[++sp] = act - 1;
				yyvsp[sp] = yyval;
				goto yynewstate;
			}
			sp--;
		}
		/* there is no state on the stack with an error shift ... abort */
		return 1;
	case 3:	/* no shift yet; clobber input char */
		if(yychar == YYEOFCODE)
			return 1;
		yychar = -1;
		goto yynewstate;
	}
	return 1;

yyacceptlab:
	return 0;
yyabortlab:
	return 1;
}
";

fn error_index(grammar: &Grammar) -> usize {
    grammar.tokens.iter().position(|t| t.name == "error").unwrap_or(1)
}

/// Cut a `<tag>` out of a declaration line.
fn take_tag(line: &mut String) -> Option<String> {
    let open = line.find('<')?;
    let close = line[open..].find('>')? + open;
    let tag = line[open + 1..close].trim().to_string();
    line.replace_range(open..=close, " ");
    Some(tag)
}

/// An action as C (`yacc.c` cpyact): `$$` is `yyval`, `$n` (n may be 0 or
/// negative) is the stack slot `n - visible` from the top, and under
/// `%union` each takes its symbol's `.tag` or an explicit `$<tag>`.
/// Strings, character constants and comments are copied untouched.
fn translate_action(
    action: &str,
    owner: &str,
    visible: &[String],
    types: &HashMap<String, String>,
) -> Result<String, String> {
    let typed = !types.is_empty();
    let chars: Vec<char> = action.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' || c == '\'' {
            out.push(c);
            i += 1;
            while i < chars.len() && chars[i] != c {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                }
                out.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                out.push(c);
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            let end = (i + 2..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '/')
                .map_or(chars.len(), |j| j + 2);
            out.extend(&chars[i..end]);
            i = end;
            continue;
        }
        if c != '$' {
            out.push(c);
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let mut tag = None;
        if chars.get(j) == Some(&'<') {
            let close = chars[j..].iter().position(|&c| c == '>').map(|p| j + p);
            let Some(close) = close else {
                return Err("bad tag construction".to_string());
            };
            tag = Some(chars[j + 1..close].iter().collect::<String>());
            j = close + 1;
        }
        if chars.get(j) == Some(&'$') {
            out.push_str("yyval");
            if typed {
                let tag = match tag {
                    Some(tag) => tag,
                    None => types
                        .get(owner)
                        .cloned()
                        .ok_or_else(|| format!("must specify type for {owner}"))?,
                };
                out.push('.');
                out.push_str(&tag);
            }
            i = j + 1;
            continue;
        }
        let negative = chars.get(j) == Some(&'-');
        let digits_at = if negative { j + 1 } else { j };
        let mut end = digits_at;
        while end < chars.len() && chars[end].is_ascii_digit() {
            end += 1;
        }
        if end == digits_at {
            out.extend(&chars[i..j]);
            i = j;
            continue;
        }
        let mut n: i64 = chars[digits_at..end].iter().collect::<String>().parse().unwrap_or(0);
        if negative {
            n = -n;
        }
        let k = visible.len() as i64;
        if n > k {
            return Err(format!("Illegal use of ${n}"));
        }
        let depth = k - n;
        if depth == 0 {
            out.push_str("yyvsp[sp]");
        } else {
            out.push_str(&format!("yyvsp[sp-{depth}]"));
        }
        if typed {
            let tag = match tag {
                Some(tag) => tag,
                None if n <= 0 => return Err(format!("must specify type of ${n}")),
                None => {
                    let symbol = &visible[n as usize - 1];
                    types
                        .get(symbol)
                        .cloned()
                        .ok_or_else(|| format!("must specify type for {symbol}"))?
                }
            };
            out.push('.');
            out.push_str(&tag);
        }
        i = end;
    }
    Ok(out)
}

/// `yacc`'s command line: Harvey's `-d -v -D n -o file -s stem -S`, plus
/// `-R` for `y.tab.rs`.  Only `y.tab.c` is written unless a flag asks.
pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut output: Option<String> = None;
    let mut stem = "y".to_string();
    let mut dflag = false;
    let mut vflag = false;
    let mut rflag = false;
    let mut yydebug: Option<String> = None;
    let mut file: Option<String> = None;
    let mut i = 0;
    let usage = |err: &mut dyn Write| {
        let _ =
            writeln!(err, "usage: yacc [-Dn] [-d] [-v] [-S] [-R] [-o output] [-s stem] grammar");
        2
    };
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--rust" {
            rflag = true;
        } else if arg == "-" || !arg.starts_with('-') || file.is_some() {
            file = Some(arg.to_string());
        } else {
            let letters: Vec<char> = arg[1..].chars().collect();
            let mut j = 0;
            while j < letters.len() {
                let c = letters[j];
                j += 1;
                match c {
                    'd' => dflag = true,
                    'v' | 'V' => vflag = true,
                    'R' => rflag = true,
                    'S' => {}
                    'D' | 'o' | 's' => {
                        let value: String = letters[j..].iter().collect();
                        let value = if !value.is_empty() {
                            j = letters.len();
                            Some(value)
                        } else {
                            i += 1;
                            args.get(i).cloned()
                        };
                        match (c, value) {
                            ('D', Some(v)) => yydebug = Some(v),
                            ('o', Some(v)) => output = Some(v),
                            ('s', Some(v)) => stem = v,
                            _ => return usage(err),
                        }
                    }
                    _ => {
                        let _ = writeln!(err, "yacc: illegal option: {c}");
                        return usage(err);
                    }
                }
            }
        }
        i += 1;
    }
    let Some(file) = file else {
        return usage(err);
    };
    let output = output.unwrap_or_else(|| format!("{stem}.tab.c"));
    let text = if file == "-" {
        let mut text = String::new();
        use std::io::Read;
        if std::io::stdin().read_to_string(&mut text).is_err() {
            let _ = writeln!(err, "yacc: cannot read stdin");
            return 1;
        }
        text
    } else {
        match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) => {
                let _ = writeln!(err, "yacc: {file}: {e}");
                return 1;
            }
        }
    };
    let grammar = match Grammar::parse(&text) {
        Ok(g) => g,
        Err(e) => {
            let _ = writeln!(err, "yacc: {file}: {e}");
            return 1;
        }
    };
    let tables = match grammar.tables() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(err, "yacc: {file}: {e}");
            return 1;
        }
    };
    for warning in &grammar.warnings {
        let _ = writeln!(err, "yacc: warning: {warning}");
    }
    for conflict in &tables.conflicts {
        let _ = writeln!(err, "yacc: conflict: {conflict}");
    }
    let dir = std::path::Path::new(&output)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let mut files: Vec<(String, String)> =
        vec![(output.clone(), grammar.source_with(&tables, yydebug.as_deref()))];
    if dflag {
        files.push((header_path(&output), grammar.header(&tables)));
    }
    if vflag {
        let report = dir.join(format!("{stem}.output"));
        files.push((report.to_string_lossy().into_owned(), grammar.output(&tables)));
    }
    if rflag {
        files.push((rust_path(&output), grammar.rust(&tables)));
    }
    for (path, text) in files {
        if let Err(e) = std::fs::write(&path, text) {
            let _ = writeln!(err, "yacc: {path}: {e}");
            return 1;
        }
    }
    let _ = out;
    0
}

fn header_path(output: &str) -> String {
    if let Some(stem) = output.strip_suffix(".c") {
        format!("{stem}.h")
    } else if output.ends_with(".h") {
        output.to_string()
    } else {
        format!("{output}.h")
    }
}

fn rust_path(output: &str) -> String {
    if let Some(stem) = output.strip_suffix(".c") {
        format!("{stem}.rs")
    } else if output.ends_with(".rs") {
        output.to_string()
    } else {
        format!("{output}.rs")
    }
}
