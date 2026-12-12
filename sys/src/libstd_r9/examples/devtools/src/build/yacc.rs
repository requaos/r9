//! `yacc` — a classic yacc reading `%token`, `%left`/`%right`, `%%`
//! rules and semantic actions, computing LALR(1) tables (canonical LR(1)
//! states merged by core) and writing `y.tab.c`, `y.tab.h`, `y.output`
//! and, on request, `y.tab.rs`.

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
    pub error_at: Option<usize>,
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
    pub fn parse(&self, tokens: &[usize]) -> ParseResult {
        let mut result = ParseResult::default();
        let mut states = vec![0usize];
        let mut values: Vec<i64> = vec![0];
        let mut at = 0;
        let limit = tokens.len() * 8 + 64;
        loop {
            result.steps += 1;
            if result.steps > limit {
                result.error_at = Some(at);
                return result;
            }
            let state = *states.last().unwrap_or(&0);
            let la = tokens.get(at).copied().unwrap_or(0);
            let action = self
                .action
                .get(state)
                .and_then(|row| row.get(la))
                .copied()
                .unwrap_or(Action::Error);
            match action {
                Action::Shift(next) => {
                    states.push(next);
                    values.push(0);
                    at += 1;
                }
                Action::Reduce(prod) => {
                    let production = &self.productions[prod];
                    let len = production.rhs.len();
                    let value = if len == 0 { 0 } else { values[values.len() - len] };
                    for _ in 0..len {
                        states.pop();
                        values.pop();
                    }
                    let state = *states.last().unwrap_or(&0);
                    let next = self
                        .goto
                        .get(state)
                        .and_then(|row| row.get(production.lhs))
                        .copied()
                        .flatten();
                    let Some(next) = next else {
                        result.error_at = Some(at);
                        return result;
                    };
                    states.push(next);
                    values.push(value);
                    result.reductions.push(prod);
                }
                Action::Accept => {
                    result.accepted = true;
                    return result;
                }
                Action::Error => {
                    result.error_at = Some(at);
                    return result;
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
                        if let Some(open) = line.find('<')
                            && let Some(close) = line[open..].find('>')
                        {
                            line.replace_range(open..open + close + 1, " ");
                        }
                        for word in line.split(|c: char| c.is_whitespace() || c == ',') {
                            let word = word.trim();
                            if word.is_empty() {
                                continue;
                            }
                            declare_token(word, None, &mut tokens, &mut token_index, &mut warnings);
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
                        if let Some(open) = line.find('<')
                            && let Some(close) = line[open..].find('>')
                        {
                            line.replace_range(open..open + close + 1, " ");
                        }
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
                        }
                    }
                    "start" => start_name = cursor.word(),
                    "union" => {
                        cursor.skip_space();
                        union_body = cursor.balanced('{', '}');
                    }
                    "type" | "expect" | "pure" | "locations" | "name" | "define" => {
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
        struct RawRule {
            lhs: String,
            rhs: Vec<String>,
            action: Option<String>,
            prec: Option<String>,
        }
        let mut raw_rules: Vec<RawRule> = Vec::new();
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
            lhs_names.insert(lhs.clone());
            cursor.skip_space();
            if cursor.bump() != Some(':') {
                return Err(format!("expected : after {lhs}"));
            }
            loop {
                let mut rhs = Vec::new();
                let mut action: Option<String> = None;
                let mut prec: Option<String> = None;
                loop {
                    cursor.skip_space();
                    if cursor.eof() {
                        break;
                    }
                    match cursor.peek().unwrap() {
                        '|' => {
                            cursor.at += 1;
                            break;
                        }
                        ';' => {
                            cursor.at += 1;
                            break;
                        }
                        '{' => {
                            action = cursor.balanced('{', '}');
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
                                rhs.push(raw);
                            } else {
                                return Err("bad character literal".to_string());
                            }
                        }
                        '"' => {
                            if let Some(text) = cursor.string_literal() {
                                rhs.push(format!("\"{text}\""));
                            }
                        }
                        _ => {
                            if let Some(word) = cursor.word() {
                                rhs.push(word);
                            } else {
                                let c = cursor.bump().unwrap_or(' ');
                                return Err(format!("unexpected {c} in a rule"));
                            }
                        }
                    }
                }
                let last =
                    matches!(cursor.chars.get(cursor.at.wrapping_sub(1)), Some('|') | Some(';'));
                raw_rules.push(RawRule { lhs: lhs.clone(), rhs, action, prec });
                if !last || cursor.chars.get(cursor.at.wrapping_sub(1)) == Some(&';') {
                    break;
                }
            }
        }
        let epilogue: String = cursor.chars[cursor.at..].iter().collect();

        // Nonterminals: the start first, then rule left sides in order.
        let start_name = start_name.or_else(|| lhs_names.iter().next().cloned());
        let Some(start_name) = start_name else {
            return Err("grammar has no rules".to_string());
        };
        if !lhs_names.contains(&start_name) {
            return Err(format!("start symbol {start_name} has no rule"));
        }
        let mut nonterminals = vec![format!("$accept"), start_name.clone()];
        for name in &lhs_names {
            if name != &start_name && !nonterminals.contains(name) {
                nonterminals.push(name.clone());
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
        }];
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
            productions.push(Production { lhs, rhs, action: raw.action.clone(), precedence });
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
        let inner = name.trim_matches('\'');
        let mut chars = inner.chars();
        let c = chars.next().unwrap_or('\0');
        if chars.next().is_some() {
            warnings.push(format!("character literal {name} is longer than one character"));
        }
        c as i32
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

fn c_ident(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Grammar {
    /// `y.tab.h`
    pub fn header(&self, tables: &Tables) -> String {
        let mut out = String::new();
        out.push_str("/* generated by devtools yacc */\n");
        out.push_str("#ifndef YACC_TAB_H\n#define YACC_TAB_H\n\n");
        if let Some(body) = &self.union_body {
            out.push_str(&format!("typedef union {{\n{body}\n}} YYSTYPE;\n"));
        } else {
            out.push_str("#ifndef YYSTYPE\n#define YYSTYPE int\n#endif\n");
        }
        out.push_str(&format!(
            "#define YYEMPTY (-2)\n#define YYEOF 0\n#define YYERRCODE {}\n\n",
            tables.externals.get(error_index(self)).copied().unwrap_or(256)
        ));
        for token in &self.tokens {
            if c_ident(&token.name) {
                out.push_str(&format!("#define {} {}\n", token.name, token.external));
            }
        }
        out.push_str(
            "\nextern YYSTYPE yylval;\nint yyparse(void);\nvoid yyerror(const char *);\n#endif\n",
        );
        out
    }

    /// `y.tab.c`: the tables and a table-driven parser skeleton.
    pub fn source(&self, tables: &Tables) -> String {
        let mut out = String::new();
        out.push_str("/* generated by devtools yacc */\n#include <stdio.h>\n#include <stdlib.h>\n#include \"y.tab.h\"\n\n");
        if !self.prologue.trim().is_empty() {
            out.push_str(&self.prologue);
            out.push('\n');
        }
        out.push_str(&format!(
            "#define YYACCEPT {}\n#define YYERROR 0\n#define YYMAXDEPTH 512\n\n",
            i32::MAX
        ));
        out.push_str(&format!(
            "static const int yyaction[{}][{}] = {{\n",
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
            "static const int yygoto[{}][{}] = {{\n",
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
        out.push_str("static const int yyr1[] = {\n  ");
        for production in &tables.productions {
            out.push_str(&format!("{},", production.lhs));
        }
        out.push_str("\n};\n");
        out.push_str("static const int yyr2[] = {\n  ");
        for production in &tables.productions {
            out.push_str(&format!("{},", production.rhs.len()));
        }
        out.push_str("\n};\n\n");
        out.push_str("static int yyterm(int tok)\n{\n  switch(tok){\n");
        for (index, external) in tables.externals.iter().enumerate().skip(1) {
            out.push_str(&format!("  case {external}: return {index};\n"));
        }
        out.push_str(&format!("  default: return {};\n  }}\n}}\n\n", error_index(self)));
        out.push_str(
"int yyparse(void)\n{\n  int yystack[YYMAXDEPTH], sp = 0, t, act, yyn, yylen, state;\n  YYSTYPE yyvsp[YYMAXDEPTH], yyval;\n  yystack[0] = 0;\n  for(;;){\n    t = yyterm(yylex());\n    for(;;){\n      state = yystack[sp];\n      act = yyaction[state][t];\n      if(act > 0){ yystack[++sp] = act - 1; yyvsp[sp] = yylval; break; }\n      if(act < 0){\n        yyn = -act - 1;\n        yylen = yyr2[yyn];\n        yyval = yylen ? yyvsp[sp - yylen + 1] : 0;\n        switch(yyn){\n",
        );
        for (index, production) in tables.productions.iter().enumerate().skip(1) {
            if let Some(action) = &production.action {
                out.push_str(&format!(
                    "        case {index}: {{{}}}\n        break;\n",
                    c_action(action)
                ));
            }
        }
        out.push_str(
"        }\n        sp -= yylen;\n        state = yygoto[yystack[sp]][yyr1[yyn]];\n        if(state < 0 || sp + 1 >= YYMAXDEPTH){ yyerror(\"parser stack overflow\"); return 1; }\n        yystack[++sp] = state; yyvsp[sp] = yyval;\n        continue;\n      }\n      if(act == YYACCEPT) return 0;\n      yyerror(\"syntax error\");\n      return 1;\n    }\n  }\n}\n",
        );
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

fn error_index(grammar: &Grammar) -> usize {
    grammar.tokens.iter().position(|t| t.name == "error").unwrap_or(1)
}

fn c_action(action: &str) -> String {
    let chars: Vec<char> = action.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            if chars.get(i + 1) == Some(&'$') {
                out.push_str("yyval");
                i += 2;
                continue;
            }
            let mut end = i + 1;
            while end < chars.len() && chars[end].is_ascii_digit() {
                end += 1;
            }
            if end > i + 1 {
                let n: usize = chars[i + 1..end].iter().collect::<String>().parse().unwrap_or(1);
                out.push_str(&format!("yyvsp[sp - yylen + {n}]"));
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `yacc`'s command line.
pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut output = "y.tab.c".to_string();
    let mut file: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => {
                i += 1;
                if i >= args.len() {
                    let _ = writeln!(err, "yacc: -o needs a file");
                    return 2;
                }
                output = args[i].clone();
            }
            "-d" | "-v" | "-R" | "--rust" => {}
            "-b" => i += 1,
            arg if arg.starts_with('-') && arg.len() > 1 => {
                let _ = writeln!(err, "yacc: unknown option {arg}");
                return 2;
            }
            arg => file = Some(arg.to_string()),
        }
        i += 1;
    }
    let Some(file) = file else {
        let _ = writeln!(err, "usage: yacc [-o output] [-d] [-v] [-R] grammar");
        return 2;
    };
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
    let header = header_path(&output);
    let rust = rust_path(&output);
    let report = std::path::Path::new(&output)
        .parent()
        .map(|parent| parent.join("y.output"))
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::PathBuf::from("y.output"));
    if let Err(e) = std::fs::write(&output, grammar.source(&tables)) {
        let _ = writeln!(err, "yacc: {output}: {e}");
        return 1;
    }
    if let Err(e) = std::fs::write(&header, grammar.header(&tables)) {
        let _ = writeln!(err, "yacc: {header}: {e}");
        return 1;
    }
    if let Err(e) = std::fs::write(&report, grammar.output(&tables)) {
        let _ = writeln!(err, "yacc: {}: {e}", report.display());
        return 1;
    }
    if let Err(e) = std::fs::write(&rust, grammar.rust(&tables)) {
        let _ = writeln!(err, "yacc: {rust}: {e}");
        return 1;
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
