//! `spin` — a minimal Promela model checker: global `byte`/`bool`/`int`
//! variables, `active proctype` processes, assignments, guards,
//! `if`/`do`, `break`, `assert` and safety `ltl` properties, checked by
//! explicit-state breadth-first search with interleaving.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::io::Write;

#[derive(Clone, Debug, PartialEq)]
enum Expr {
    Num(i64),
    Var(String),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
enum Stmt {
    Assign(String, Expr),
    Inc(String, i64),
    Assert(Expr),
    Expr(Expr),
    If(Vec<Choice>),
    Do(Vec<Choice>),
    Break,
    Skip,
    Block(Vec<Stmt>),
}

type Choice = (Option<Expr>, Vec<Stmt>);

#[derive(Clone, Debug)]
struct Process {
    name: String,
    statements: Vec<Stmt>,
    active: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    vars: BTreeMap<String, (u8, i64)>, // 0 byte, 1 bool, 2 int
    processes: Vec<Process>,
    ltl: Vec<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Byte,
    Bool,
    Int,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word(String),
    Num(i64),
    Op(String),
    Eof,
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    tokens: Vec<Tok>,
    pos: usize,
}

impl Lexer {
    fn new(text: &str) -> Lexer {
        let chars: Vec<char> = text.chars().collect();
        let mut lexer = Lexer { chars, at: 0, tokens: Vec::new(), pos: 0 };
        lexer.lex();
        lexer
    }

    fn lex(&mut self) {
        while self.at < self.chars.len() {
            let c = self.chars[self.at];
            if c.is_whitespace() {
                self.at += 1;
                continue;
            }
            if c == '/' && self.chars.get(self.at + 1) == Some(&'/') {
                while self.at < self.chars.len() && self.chars[self.at] != '\n' {
                    self.at += 1;
                }
                continue;
            }
            if c == '/' && self.chars.get(self.at + 1) == Some(&'*') {
                self.at += 2;
                while self.at + 1 < self.chars.len()
                    && !(self.chars[self.at] == '*' && self.chars[self.at + 1] == '/')
                {
                    self.at += 1;
                }
                self.at = (self.at + 2).min(self.chars.len());
                continue;
            }
            if c.is_ascii_digit() {
                let start = self.at;
                while self.at < self.chars.len() && self.chars[self.at].is_ascii_digit() {
                    self.at += 1;
                }
                let text: String = self.chars[start..self.at].iter().collect();
                self.tokens.push(Tok::Num(text.parse().unwrap_or(0)));
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let start = self.at;
                while self.at < self.chars.len()
                    && (self.chars[self.at].is_alphanumeric() || self.chars[self.at] == '_')
                {
                    self.at += 1;
                }
                self.tokens.push(Tok::Word(self.chars[start..self.at].iter().collect()));
                continue;
            }
            let two: String =
                self.chars[self.at..(self.at + 2).min(self.chars.len())].iter().collect();
            if ["::", "->", "==", "!=", "<=", ">=", "&&", "||", "++", "--"].contains(&two.as_str())
            {
                self.tokens.push(Tok::Op(two));
                self.at += 2;
                continue;
            }
            self.tokens.push(Tok::Op(c.to_string()));
            self.at += 1;
        }
        self.tokens.push(Tok::Eof);
    }

    fn peek(&self) -> Tok {
        self.tokens.get(self.pos).cloned().unwrap_or(Tok::Eof)
    }

    fn bump(&mut self) -> Tok {
        let token = self.peek();
        self.pos += 1;
        token
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Tok::Op(ref o) if o == op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_word(&mut self, word: &str) -> bool {
        if matches!(self.peek(), Tok::Word(ref o) if o == word) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}

struct Parser {
    lexer: Lexer,
}

impl Parser {
    fn new(text: &str) -> Parser {
        Parser { lexer: Lexer::new(text) }
    }

    fn parse(&mut self) -> Result<Model, String> {
        let mut model = Model::default();
        loop {
            match self.lexer.peek() {
                Tok::Eof => break,
                Tok::Word(ref word)
                    if matches!(word.as_str(), "byte" | "bool" | "int" | "short") =>
                {
                    let kind = word.clone();
                    self.lexer.bump();
                    loop {
                        let name = match self.lexer.bump() {
                            Tok::Word(name) => name,
                            _ => return Err("expected a variable name".to_string()),
                        };
                        let mut value = 0i64;
                        if self.lexer.eat_op("=") {
                            value = self.constant()?;
                        }
                        model.vars.insert(name, (kind_number(&kind), value));
                        if !self.lexer.eat_op(",") {
                            break;
                        }
                    }
                    self.lexer.eat_op(";");
                }
                Tok::Word(ref word) if word == "active" || word == "proctype" => {
                    let active = self.lexer.eat_word("active");
                    let mut count = 1usize;
                    if active && self.lexer.eat_op("[") {
                        count = match self.lexer.bump() {
                            Tok::Num(n) => n as usize,
                            _ => 1,
                        };
                        self.lexer.eat_op("]");
                    }
                    self.lexer.eat_word("proctype");
                    let name = match self.lexer.bump() {
                        Tok::Word(name) => name,
                        _ => return Err("expected a proctype name".to_string()),
                    };
                    if !self.lexer.eat_op("(") {
                        return Err("expected ( after proctype name".to_string());
                    }
                    while !self.lexer.eat_op(")") {
                        if matches!(self.lexer.peek(), Tok::Eof) {
                            return Err("missing ) in proctype".to_string());
                        }
                        self.lexer.bump();
                    }
                    let body = self.block()?;
                    model.processes.push(Process {
                        name,
                        statements: body,
                        active: if active { count } else { 0 },
                    });
                }
                Tok::Word(ref word) if word == "init" => {
                    self.lexer.bump();
                    let body = self.block()?;
                    model.processes.push(Process {
                        name: "init".to_string(),
                        statements: body,
                        active: 1,
                    });
                }
                Tok::Word(ref word) if word == "ltl" => {
                    self.lexer.bump();
                    if self.lexer.eat_op("{") {
                        let expr = self.expression()?;
                        self.lexer.eat_op("}");
                        model.ltl.push(expr);
                    } else {
                        self.lexer.bump();
                    }
                }
                Tok::Word(ref word) if word == "never" => {
                    self.lexer.bump();
                    let _ = self.block()?;
                }
                _ => {
                    return Err("expected a declaration, proctype or init".to_string());
                }
            }
        }
        Ok(model)
    }

    fn constant(&mut self) -> Result<i64, String> {
        match self.lexer.bump() {
            Tok::Num(n) => Ok(n),
            Tok::Op(op) if op == "-" => Ok(-self.constant()?),
            _ => Err("expected a constant".to_string()),
        }
    }

    fn block(&mut self) -> Result<Vec<Stmt>, String> {
        if !self.lexer.eat_op("{") {
            return Err("expected {".to_string());
        }
        let mut statements = Vec::new();
        loop {
            while self.lexer.eat_op(";") {}
            if self.lexer.eat_op("}") {
                break;
            }
            if matches!(self.lexer.peek(), Tok::Eof) {
                return Err("missing }".to_string());
            }
            statements.push(self.statement()?);
        }
        Ok(statements)
    }

    fn statement(&mut self) -> Result<Stmt, String> {
        if self.lexer.eat_word("if") {
            return Ok(Stmt::If(self.options("fi")?));
        }
        if self.lexer.eat_word("do") {
            return Ok(Stmt::Do(self.options("od")?));
        }
        if self.lexer.eat_word("atomic") {
            return Ok(Stmt::Block(self.block()?));
        }
        if self.lexer.eat_word("break") {
            self.lexer.eat_op(";");
            return Ok(Stmt::Break);
        }
        if self.lexer.eat_word("skip") {
            self.lexer.eat_op(";");
            return Ok(Stmt::Skip);
        }
        if self.lexer.eat_word("assert") {
            self.lexer.eat_op("(");
            let expr = self.expression()?;
            self.lexer.eat_op(")");
            self.lexer.eat_op(";");
            return Ok(Stmt::Assert(expr));
        }
        if self.lexer.eat_op("{") {
            self.lexer.pos -= 1;
            return Ok(Stmt::Block(self.block()?));
        }
        // An assignment or guard.
        let expr = self.expression()?;
        if self.lexer.eat_op("->") {
            let rest = self.statement()?;
            return Ok(Stmt::If(vec![(Some(expr), vec![rest])]));
        }
        if self.lexer.eat_op("=") {
            if let Expr::Var(name) = expr {
                let value = self.expression()?;
                self.lexer.eat_op(";");
                return Ok(Stmt::Assign(name, value));
            }
            return Err("assignment needs a variable".to_string());
        }
        if self.lexer.eat_op("++") {
            if let Expr::Var(name) = expr {
                self.lexer.eat_op(";");
                return Ok(Stmt::Inc(name, 1));
            }
            return Err("++ needs a variable".to_string());
        }
        if self.lexer.eat_op("--") {
            if let Expr::Var(name) = expr {
                self.lexer.eat_op(";");
                return Ok(Stmt::Inc(name, -1));
            }
            return Err("-- needs a variable".to_string());
        }
        self.lexer.eat_op(";");
        Ok(Stmt::Expr(expr))
    }

    fn options(&mut self, terminator: &str) -> Result<Vec<Choice>, String> {
        let mut options = Vec::new();
        loop {
            while self.lexer.eat_op(";") {}
            if self.lexer.eat_word(terminator) {
                break;
            }
            if !self.lexer.eat_op("::") {
                return Err(format!("expected :: or {terminator}"));
            }
            let guard = if self.lexer.eat_word("else") {
                self.lexer.eat_op("->");
                None
            } else {
                let expr = self.expression()?;
                self.lexer.eat_op("->");
                Some(expr)
            };
            let mut body = Vec::new();
            loop {
                while self.lexer.eat_op(";") {}
                if self.lexer.eat_op("::") {
                    self.lexer.pos -= 1;
                    break;
                }
                if matches!(self.lexer.peek(), Tok::Word(ref w) if w == terminator) {
                    break;
                }
                if matches!(self.lexer.peek(), Tok::Eof) {
                    return Err(format!("missing {terminator}"));
                }
                body.push(self.statement()?);
            }
            options.push((guard, body));
        }
        Ok(options)
    }

    fn expression(&mut self) -> Result<Expr, String> {
        self.or()
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut left = self.and()?;
        while self.lexer.eat_op("||") {
            let right = self.and()?;
            left = Expr::Binary("||".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut left = self.comparison()?;
        while self.lexer.eat_op("&&") {
            let right = self.comparison()?;
            left = Expr::Binary("&&".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let mut left = self.additive()?;
        loop {
            let op = match self.lexer.peek() {
                Tok::Op(ref op) if ["==", "!=", "<", "<=", ">", ">="].contains(&op.as_str()) => {
                    op.clone()
                }
                _ => break,
            };
            self.lexer.bump();
            let right = self.additive()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.multiplicative()?;
        loop {
            let op = match self.lexer.peek() {
                Tok::Op(ref op) if op == "+" || op == "-" => op.clone(),
                _ => break,
            };
            self.lexer.bump();
            let right = self.multiplicative()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        loop {
            let op = match self.lexer.peek() {
                Tok::Op(ref op) if op == "*" || op == "/" || op == "%" => op.clone(),
                _ => break,
            };
            self.lexer.bump();
            let right = self.unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.lexer.eat_op("!") {
            return Ok(Expr::Unary("!".into(), Box::new(self.unary()?)));
        }
        if self.lexer.eat_op("-") {
            return Ok(Expr::Unary("-".into(), Box::new(self.unary()?)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, String> {
        match self.lexer.bump() {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Word(name) => Ok(Expr::Var(name)),
            Tok::Op(op) if op == "(" => {
                let expr = self.expression()?;
                self.lexer.eat_op(")");
                Ok(expr)
            }
            other => Err(format!("unexpected {other:?} in expression")),
        }
    }
}

fn kind_number(name: &str) -> u8 {
    match name {
        "bool" => 1,
        "int" | "short" => 2,
        _ => 0,
    }
}

fn kind_of(name: &str) -> Kind {
    match name {
        "bool" => Kind::Bool,
        "int" | "short" => Kind::Int,
        _ => Kind::Byte,
    }
}

#[derive(Clone, Copy, Debug)]
enum Guard {
    Always,
    Expr(usize),
    Else,
}

#[derive(Clone, Debug)]
enum Action {
    Assign(String, usize),
    Inc(String, i64),
    Assert(usize),
}

#[derive(Clone, Debug)]
struct Edge {
    guard: Guard,
    action: Option<Action>,
    target: usize,
}

#[derive(Clone, Debug, Default)]
struct Node {
    edges: Vec<Edge>,
}

#[derive(Clone, Debug, Default)]
struct Cfg {
    nodes: Vec<Node>,
    entry: usize,
}

struct Compiler<'a> {
    cfg: &'a mut Cfg,
    exprs: &'a mut Vec<Expr>,
}

impl Compiler<'_> {
    fn node(&mut self) -> usize {
        self.cfg.nodes.push(Node::default());
        self.cfg.nodes.len() - 1
    }

    fn expr(&mut self, expr: &Expr) -> usize {
        self.exprs.push(expr.clone());
        self.exprs.len() - 1
    }

    fn compile(&mut self, statement: &Stmt, next: usize, break_target: Option<usize>) -> usize {
        match statement {
            Stmt::Assign(name, expr) => {
                let index = self.expr(expr);
                let node = self.node();
                self.cfg.nodes[node].edges.push(Edge {
                    guard: Guard::Always,
                    action: Some(Action::Assign(name.clone(), index)),
                    target: next,
                });
                node
            }
            Stmt::Inc(name, delta) => {
                let node = self.node();
                self.cfg.nodes[node].edges.push(Edge {
                    guard: Guard::Always,
                    action: Some(Action::Inc(name.clone(), *delta)),
                    target: next,
                });
                node
            }
            Stmt::Assert(expr) => {
                let index = self.expr(expr);
                let node = self.node();
                self.cfg.nodes[node].edges.push(Edge {
                    guard: Guard::Always,
                    action: Some(Action::Assert(index)),
                    target: next,
                });
                node
            }
            Stmt::Expr(expr) => {
                let index = self.expr(expr);
                let node = self.node();
                self.cfg.nodes[node].edges.push(Edge {
                    guard: Guard::Expr(index),
                    action: None,
                    target: next,
                });
                node
            }
            Stmt::Skip => next,
            Stmt::Block(statements) => {
                let mut current = next;
                for statement in statements.iter().rev() {
                    current = self.compile(statement, current, break_target);
                }
                current
            }
            Stmt::Break => break_target.unwrap_or(next),
            Stmt::If(options) => {
                let node = self.node();
                for (guard, body) in options {
                    let entry = {
                        let mut current = next;
                        for statement in body.iter().rev() {
                            current = self.compile(statement, current, break_target);
                        }
                        current
                    };
                    let guard = match guard {
                        None => Guard::Else,
                        Some(expr) => Guard::Expr(self.expr(expr)),
                    };
                    self.cfg.nodes[node].edges.push(Edge { guard, action: None, target: entry });
                }
                node
            }
            Stmt::Do(options) => {
                let header = self.node();
                let exit = self.node();
                self.cfg.nodes[exit].edges.push(Edge {
                    guard: Guard::Always,
                    action: None,
                    target: next,
                });
                for (guard, body) in options {
                    let entry = {
                        let mut current = header;
                        for statement in body.iter().rev() {
                            current = self.compile(statement, current, Some(exit));
                        }
                        current
                    };
                    let guard = match guard {
                        None => Guard::Else,
                        Some(expr) => Guard::Expr(self.expr(expr)),
                    };
                    self.cfg.nodes[header].edges.push(Edge { guard, action: None, target: entry });
                }
                header
            }
        }
    }
}

/// The checker's answer.
#[derive(Clone, Debug, Default)]
pub struct CheckResult {
    pub states: usize,
    pub transitions: usize,
    pub errors: Vec<String>,
}

/// Check the model: breadth-first, interleaved processes.
pub fn check(model: &Model) -> CheckResult {
    let mut result = CheckResult::default();
    let mut exprs = Vec::new();
    let mut cfgs = Vec::new();
    for process in &model.processes {
        let mut cfg = Cfg::default();
        let halt = cfg.nodes.len();
        cfg.nodes.push(Node::default());
        cfg.entry = {
            let mut compiler = Compiler { cfg: &mut cfg, exprs: &mut exprs };
            let mut current = halt;
            for statement in process.statements.iter().rev() {
                current = compiler.compile(statement, current, None);
            }
            current
        };
        for _ in 0..process.active {
            cfgs.push(cfg.clone());
        }
    }
    let nprocs = cfgs.len();
    let halt_pcs: Vec<usize> = vec![0; nprocs];
    let mut initial_vars = Vec::new();
    for (kind, value) in model.vars.values() {
        initial_vars.push(match kind {
            1 => (*value != 0) as i64,
            2 => *value,
            _ => *value & 0xff,
        });
    }
    let names: Vec<String> = model.vars.keys().cloned().collect();

    let mut start = initial_vars.clone();
    start.extend(cfgs.iter().map(|cfg| cfg.entry as i64));
    let mut queue = VecDeque::from([start.clone()]);
    let mut seen: HashSet<Vec<i64>> = HashSet::from([start]);
    let mut deadlocks = BTreeSet::new();
    while let Some(state) = queue.pop_front() {
        result.states += 1;
        if result.states > 200_000 {
            result.errors.push("state limit reached".to_string());
            break;
        }
        let vars = &state[..names.len()];
        let pcs = &state[names.len()..];
        for (index, expr) in model.ltl.iter().enumerate() {
            if eval(expr, vars, &names) == 0 {
                result.errors.push(format!("ltl property {} violated", index + 1));
            }
        }
        let mut enabled = 0;
        for pid in 0..nprocs {
            let pc = pcs[pid] as usize;
            if pc == halt_pcs[pid] {
                continue;
            }
            let Some(node) = cfgs[pid].nodes.get(pc) else {
                continue;
            };
            let mut previous_true = false;
            for edge in &node.edges {
                let guard_ok = match edge.guard {
                    Guard::Always => true,
                    Guard::Expr(index) => {
                        let ok = eval(&exprs[index], vars, &names) != 0;
                        if ok {
                            previous_true = true;
                        }
                        ok
                    }
                    Guard::Else => !previous_true,
                };
                if !guard_ok {
                    continue;
                }
                enabled += 1;
                let mut next = state.clone();
                if let Some(action) = &edge.action {
                    match action {
                        Action::Assign(name, index) => {
                            let value = eval(&exprs[*index], vars, &names);
                            let slot = name_index(&names, name);
                            if let Some(slot) = slot {
                                let kind = kind_of(&names[slot]);
                                next[slot] = coerce(kind, value);
                                result.transitions += 1;
                            }
                        }
                        Action::Inc(name, delta) => {
                            if let Some(slot) = name_index(&names, name) {
                                let kind = kind_of(&names[slot]);
                                next[slot] = coerce(kind, next[slot] + delta);
                                result.transitions += 1;
                            }
                        }
                        Action::Assert(index) => {
                            if eval(&exprs[*index], vars, &names) == 0 {
                                result.errors.push(format!(
                                    "assertion violated in {}",
                                    model
                                        .processes
                                        .get(pid % model.processes.len())
                                        .map(|p| p.name.as_str())
                                        .unwrap_or("process")
                                ));
                            }
                        }
                    }
                }
                next[names.len() + pid] = edge.target as i64;
                if seen.insert(next.clone()) {
                    queue.push_back(next);
                } else {
                    result.transitions += 0;
                }
            }
        }
        if enabled == 0 && pcs.iter().zip(&halt_pcs).any(|(pc, halt)| *pc as usize != *halt) {
            deadlocks.insert(vars.to_vec());
        }
    }
    for _ in deadlocks {
        result.errors.push("deadlock".to_string());
    }
    result
}

fn name_index(names: &[String], name: &str) -> Option<usize> {
    names.iter().position(|n| n == name)
}

fn coerce(kind: Kind, value: i64) -> i64 {
    match kind {
        Kind::Byte => value & 0xff,
        Kind::Bool => (value != 0) as i64,
        Kind::Int => value,
    }
}

fn eval(expr: &Expr, vars: &[i64], names: &[String]) -> i64 {
    match expr {
        Expr::Num(n) => *n,
        Expr::Var(name) => name_index(names, name).map(|i| vars[i]).unwrap_or(0),
        Expr::Unary(op, inner) => {
            let value = eval(inner, vars, names);
            match op.as_str() {
                "!" => (value == 0) as i64,
                "-" => -value,
                _ => value,
            }
        }
        Expr::Binary(op, left, right) => {
            if op == "&&" {
                return (eval(left, vars, names) != 0 && eval(right, vars, names) != 0) as i64;
            }
            if op == "||" {
                return (eval(left, vars, names) != 0 || eval(right, vars, names) != 0) as i64;
            }
            let l = eval(left, vars, names);
            let r = eval(right, vars, names);
            match op.as_str() {
                "+" => l.wrapping_add(r),
                "-" => l.wrapping_sub(r),
                "*" => l.wrapping_mul(r),
                "/" => {
                    if r == 0 {
                        0
                    } else {
                        l / r
                    }
                }
                "%" => {
                    if r == 0 {
                        0
                    } else {
                        l % r
                    }
                }
                "==" => (l == r) as i64,
                "!=" => (l != r) as i64,
                "<" => (l < r) as i64,
                "<=" => (l <= r) as i64,
                ">" => (l > r) as i64,
                ">=" => (l >= r) as i64,
                _ => 0,
            }
        }
    }
}

impl Model {
    pub fn parse(text: &str) -> Result<Model, String> {
        Parser::new(text).parse()
    }

    pub fn check(&self) -> CheckResult {
        check(self)
    }
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut verbose = false;
    let mut file = None;
    for arg in args {
        if arg == "-v" || arg == "-a" {
            verbose = true;
        } else if arg.starts_with('-') && arg.len() > 1 {
            let _ = writeln!(err, "usage: spin [-v] model.pml");
            return 2;
        } else {
            file = Some(arg.clone());
        }
    }
    let Some(file) = file else {
        let _ = writeln!(err, "usage: spin [-v] model.pml");
        return 2;
    };
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) => {
            let _ = writeln!(err, "spin: {file}: {e}");
            return 1;
        }
    };
    let model = match Model::parse(&text) {
        Ok(model) => model,
        Err(e) => {
            let _ = writeln!(err, "spin: {file}: {e}");
            return 1;
        }
    };
    let result = model.check();
    for error in &result.errors {
        let _ = writeln!(out, "spin: {error}");
    }
    if verbose || result.errors.is_empty() {
        let _ = writeln!(
            out,
            "spin: {} states, {} transitions, {}",
            result.states,
            result.transitions,
            if result.errors.is_empty() { "no errors" } else { "errors found" }
        );
    }
    if result.errors.is_empty() { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_reaches_one_state_per_value() {
        let model = Model::parse(
            "byte x = 0;\nactive proctype P() {\n  do\n  :: x < 3 -> x++\n  :: else -> break\n  od\n}\n",
        )
        .unwrap();
        let result = model.check();
        assert!(result.states >= 4);
        assert!(result.errors.is_empty());
    }

    #[test]
    fn an_assertion_is_checked() {
        let model =
            Model::parse("byte x = 0;\nactive proctype P() { x = 1; assert(x == 1); }").unwrap();
        assert!(model.check().errors.is_empty());
        let bad = Model::parse("byte x = 0;\nactive proctype P() { assert(x == 1); }").unwrap();
        assert!(!bad.check().errors.is_empty());
    }
}
