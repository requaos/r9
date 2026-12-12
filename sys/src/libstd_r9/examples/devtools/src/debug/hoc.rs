//! `hoc` — the Kernighan & Pike programmable calculator: floating-point
//! expressions, variables, `func`/`proc` definitions, recursion,
//! `if`/`while`/`for`, `print`, and the donor's math builtins, compiled to
//! a small stack bytecode and run by a VM.

use std::collections::HashMap;
use std::io::Write;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Op(String),
    Newline,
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
            if c == ' ' || c == '\t' || c == '\r' {
                self.at += 1;
                continue;
            }
            if c == '#' {
                while self.at < self.chars.len() && self.chars[self.at] != '\n' {
                    self.at += 1;
                }
                continue;
            }
            if c == '\\' && self.chars.get(self.at + 1) == Some(&'\n') {
                self.at += 2;
                continue;
            }
            if c == '\n' {
                self.tokens.push(Tok::Newline);
                self.at += 1;
                continue;
            }
            if c.is_ascii_digit() || c == '.' {
                let start = self.at;
                while self.at < self.chars.len()
                    && (self.chars[self.at].is_ascii_digit()
                        || self.chars[self.at] == '.'
                        || self.chars[self.at] == 'e'
                        || self.chars[self.at] == 'E'
                        || ((self.chars[self.at] == '+' || self.chars[self.at] == '-')
                            && self.at > start
                            && (self.chars[self.at - 1] == 'e' || self.chars[self.at - 1] == 'E')))
                {
                    self.at += 1;
                }
                let text: String = self.chars[start..self.at].iter().collect();
                self.tokens.push(Tok::Num(text.parse().unwrap_or(0.0)));
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let start = self.at;
                while self.at < self.chars.len()
                    && (self.chars[self.at].is_alphanumeric() || self.chars[self.at] == '_')
                {
                    self.at += 1;
                }
                self.tokens.push(Tok::Ident(self.chars[start..self.at].iter().collect()));
                continue;
            }
            if c == '"' {
                self.at += 1;
                let mut text = String::new();
                while self.at < self.chars.len() {
                    let c = self.chars[self.at];
                    if c == '\\' && self.at + 1 < self.chars.len() {
                        self.at += 1;
                        text.push(match self.chars[self.at] {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        });
                        self.at += 1;
                        continue;
                    }
                    if c == '"' {
                        self.at += 1;
                        break;
                    }
                    text.push(c);
                    self.at += 1;
                }
                self.tokens.push(Tok::Str(text));
                continue;
            }
            // longest operator first
            let rest: String =
                self.chars[self.at..self.at + 2.min(self.chars.len() - self.at)].iter().collect();
            let two =
                ["==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "++", "--"]
                    .iter()
                    .find(|op| rest.starts_with(**op))
                    .copied();
            if let Some(op) = two {
                self.tokens.push(Tok::Op(op.to_string()));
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

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Tok::Newline)
            || matches!(self.peek(), Tok::Op(ref op) if op == ";")
        {
            self.pos += 1;
        }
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
        if matches!(self.peek(), Tok::Ident(ref o) if o == word) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}

impl Tok {
    fn as_op(&self) -> Option<&str> {
        match self {
            Tok::Op(op) => Some(op),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    Var(String),
    Str(String),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Assign(String, String, Box<Expr>),
    Call(String, Vec<Expr>),
    IncDec(String, bool, bool), // name, increment, prefix
}

#[derive(Clone, Debug)]
enum Stmt {
    Expr(Expr),
    Print(Vec<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    For(Box<Stmt>, Expr, Box<Stmt>, Box<Stmt>),
    Block(Vec<Stmt>),
    Return(Option<Expr>),
    Func(String, Vec<String>, Box<Stmt>, bool),
}

struct Parser {
    lexer: Lexer,
    depth: usize,
}

impl Parser {
    fn new(text: &str) -> Parser {
        Parser { lexer: Lexer::new(text), depth: 0 }
    }

    fn parse(&mut self) -> Result<Vec<Stmt>, String> {
        let mut stmts = Vec::new();
        loop {
            self.lexer.skip_separators();
            if matches!(self.lexer.peek(), Tok::Eof) {
                break;
            }
            stmts.push(self.statement()?);
            self.lexer.skip_separators();
        }
        Ok(stmts)
    }

    fn statement(&mut self) -> Result<Stmt, String> {
        self.depth += 1;
        if self.depth > 128 {
            return Err("statements nest too deeply".to_string());
        }
        let result = self.statement_inner();
        self.depth -= 1;
        result
    }

    fn statement_inner(&mut self) -> Result<Stmt, String> {
        if self.lexer.eat_word("print") {
            let mut values = vec![self.expression()?];
            while self.lexer.eat_op(",") {
                values.push(self.expression()?);
            }
            return Ok(Stmt::Print(values));
        }
        if self.lexer.eat_word("return") {
            if matches!(self.lexer.peek(), Tok::Newline | Tok::Eof) {
                return Ok(Stmt::Return(None));
            }
            return Ok(Stmt::Return(Some(self.expression()?)));
        }
        if self.lexer.eat_word("if") {
            self.lexer.eat_op("(");
            let condition = self.expression()?;
            self.lexer.eat_op(")");
            let then = Box::new(self.statement()?);
            self.lexer.skip_separators();
            let otherwise =
                if self.lexer.eat_word("else") { Some(Box::new(self.statement()?)) } else { None };
            return Ok(Stmt::If(condition, then, otherwise));
        }
        if self.lexer.eat_word("while") {
            self.lexer.eat_op("(");
            let condition = self.expression()?;
            self.lexer.eat_op(")");
            let body = Box::new(self.statement()?);
            return Ok(Stmt::While(condition, body));
        }
        if self.lexer.eat_word("for") {
            self.lexer.eat_op("(");
            let init = if self.lexer.eat_op(";") {
                Stmt::Block(Vec::new())
            } else {
                let stmt = Stmt::Expr(self.expression()?);
                self.lexer.eat_op(";");
                stmt
            };
            let condition = if self.lexer.eat_op(";") {
                Expr::Num(1.0)
            } else {
                let expr = self.expression()?;
                self.lexer.eat_op(";");
                expr
            };
            let post = if self.lexer.eat_op(")") {
                Stmt::Block(Vec::new())
            } else {
                let expr = self.expression()?;
                self.lexer.eat_op(")");
                Stmt::Expr(expr)
            };
            let body = Box::new(self.statement()?);
            return Ok(Stmt::For(Box::new(init), condition, Box::new(post), body));
        }
        if self.lexer.eat_word("func") || self.lexer.eat_word("proc") {
            // `eat_word` consumed one of them; a proc is not a value.
            let is_proc = !matches!(self.lexer.tokens.get(self.lexer.pos - 1), Some(Tok::Ident(w)) if w == "func");
            let name = match self.lexer.bump() {
                Tok::Ident(name) => name,
                _ => return Err("expected a function name".to_string()),
            };
            self.lexer.eat_op("(");
            let mut params = Vec::new();
            if !self.lexer.eat_op(")") {
                loop {
                    match self.lexer.bump() {
                        Tok::Ident(param) => params.push(param),
                        _ => return Err("expected a parameter name".to_string()),
                    }
                    if self.lexer.eat_op(")") {
                        break;
                    }
                    self.lexer.eat_op(",");
                }
            }
            let body = Box::new(self.statement()?);
            return Ok(Stmt::Func(name, params, body, is_proc));
        }
        if self.lexer.eat_op("{") {
            let mut stmts = Vec::new();
            loop {
                self.lexer.skip_separators();
                if self.lexer.eat_op("}") {
                    break;
                }
                if matches!(self.lexer.peek(), Tok::Eof) {
                    return Err("missing }".to_string());
                }
                stmts.push(self.statement()?);
                self.lexer.skip_separators();
            }
            return Ok(Stmt::Block(stmts));
        }
        Ok(Stmt::Expr(self.expression()?))
    }

    fn expression(&mut self) -> Result<Expr, String> {
        self.assignment()
    }

    fn assignment(&mut self) -> Result<Expr, String> {
        let left = self.or()?;
        let op = self.lexer.peek().as_op().map(str::to_string);
        if let Some(op) = op
            && ["=", "+=", "-=", "*=", "/=", "%="].contains(&op.as_str())
        {
            let Expr::Var(name) = left else {
                return Err("assignment needs a variable on the left".to_string());
            };
            self.lexer.bump();
            let value = self.assignment()?;
            return Ok(Expr::Assign(name, op, Box::new(value)));
        }
        Ok(left)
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
        while let Some(op) = self
            .lexer
            .peek()
            .as_op()
            .filter(|op| ["==", "!=", "<", "<=", ">", ">="].contains(op))
            .map(str::to_string)
        {
            self.lexer.bump();
            let right = self.additive()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.multiplicative()?;
        while let Some(op) =
            self.lexer.peek().as_op().filter(|op| ["+", "-"].contains(op)).map(str::to_string)
        {
            self.lexer.bump();
            let right = self.multiplicative()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        while let Some(op) =
            self.lexer.peek().as_op().filter(|op| ["*", "/", "%"].contains(op)).map(str::to_string)
        {
            self.lexer.bump();
            let right = self.unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.lexer.eat_op("-") {
            return Ok(Expr::Unary("-".into(), Box::new(self.unary()?)));
        }
        if self.lexer.eat_op("!") {
            return Ok(Expr::Unary("!".into(), Box::new(self.unary()?)));
        }
        if self.lexer.eat_op("++") {
            if let Tok::Ident(name) = self.lexer.bump() {
                return Ok(Expr::IncDec(name, true, true));
            }
            return Err("++ needs a variable".to_string());
        }
        if self.lexer.eat_op("--") {
            if let Tok::Ident(name) = self.lexer.bump() {
                return Ok(Expr::IncDec(name, false, true));
            }
            return Err("-- needs a variable".to_string());
        }
        self.power()
    }

    fn power(&mut self) -> Result<Expr, String> {
        let left = self.postfix()?;
        if self.lexer.eat_op("^") {
            let right = self.unary()?;
            return Ok(Expr::Binary("^".into(), Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut expr = self.primary()?;
        if let Expr::Var(name) = expr {
            if self.lexer.eat_op("++") {
                return Ok(Expr::IncDec(name, true, false));
            }
            if self.lexer.eat_op("--") {
                return Ok(Expr::IncDec(name, false, false));
            }
            expr = Expr::Var(name);
        }
        Ok(expr)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        match self.lexer.bump() {
            Tok::Num(value) => Ok(Expr::Num(value)),
            Tok::Str(text) => Ok(Expr::Str(text)),
            Tok::Ident(name) => {
                if self.lexer.eat_op("(") {
                    let mut args = Vec::new();
                    if !self.lexer.eat_op(")") {
                        loop {
                            args.push(self.expression()?);
                            if self.lexer.eat_op(")") {
                                break;
                            }
                            if !self.lexer.eat_op(",") {
                                return Err(format!("expected , or ) in call to {name}"));
                            }
                        }
                    }
                    return Ok(Expr::Call(name, args));
                }
                Ok(Expr::Var(name))
            }
            Tok::Op(op) if op == "(" => {
                let expr = self.expression()?;
                if !self.lexer.eat_op(")") {
                    return Err("missing )".to_string());
                }
                Ok(expr)
            }
            Tok::Op(op) => Err(format!("unexpected {op}")),
            Tok::Newline => Err("unexpected newline in expression".to_string()),
            Tok::Eof => Err("unexpected end of input".to_string()),
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    Const(f64),
    Load(String),
    Store(String, String),
    Unary(String),
    Binary(String),
    IncDec(String, bool, bool),
    Jmp(usize),
    Jz(usize),
    Call(String, usize),
    Pop,
    Print,
    Return,
}

#[derive(Clone, Debug, Default)]
struct Function {
    params: Vec<String>,
    code: Vec<Op>,
    is_proc: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Hoc {
    functions: HashMap<String, Function>,
    globals: HashMap<String, f64>,
    output: Vec<String>,
    steps: u64,
}

impl Hoc {
    pub fn new() -> Hoc {
        let mut hoc = Hoc::default();
        for (name, value) in [
            ("PI", std::f64::consts::PI),
            ("E", std::f64::consts::E),
            ("GAMMA", 0.577_215_664_901_532_9),
            ("DEG", 57.295_779_513_082_32),
            ("PHI", 1.618_033_988_749_895),
        ] {
            hoc.globals.insert(name.to_string(), value);
        }
        hoc
    }

    pub fn globals(&self) -> &HashMap<String, f64> {
        &self.globals
    }

    /// Compile and run a whole program, returning the printed lines.
    pub fn run(&mut self, source: &str) -> Result<Vec<String>, String> {
        self.output.clear();
        let mut parser = Parser::new(source);
        let statements = parser.parse()?;
        for statement in &statements {
            self.exec_statement(statement)?;
        }
        Ok(std::mem::take(&mut self.output))
    }

    fn exec_statement(&mut self, statement: &Stmt) -> Result<bool, String> {
        match statement {
            Stmt::Expr(expr) => {
                self.eval(expr)?;
                Ok(false)
            }
            Stmt::Print(values) => {
                let mut line = String::new();
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        line.push('\t');
                    }
                    match value {
                        Expr::Str(text) => line.push_str(text),
                        _ => line.push_str(&format_number(self.eval(value)?)),
                    }
                }
                self.output.push(line);
                Ok(false)
            }
            Stmt::If(condition, then, otherwise) => {
                if truthy(self.eval(condition)?) {
                    self.exec_statement(then)
                } else if let Some(otherwise) = otherwise {
                    self.exec_statement(otherwise)
                } else {
                    Ok(false)
                }
            }
            Stmt::While(condition, body) => {
                while truthy(self.eval(condition)?) {
                    if self.exec_statement(body)? {
                        return Ok(true);
                    }
                    self.steps += 1;
                    if self.steps > 10_000_000 {
                        return Err("program ran too long".to_string());
                    }
                }
                Ok(false)
            }
            Stmt::For(init, condition, post, body) => {
                self.exec_statement(init)?;
                while truthy(self.eval(condition)?) {
                    if self.exec_statement(body)? {
                        return Ok(true);
                    }
                    self.exec_statement(post)?;
                    self.steps += 1;
                    if self.steps > 10_000_000 {
                        return Err("program ran too long".to_string());
                    }
                }
                Ok(false)
            }
            Stmt::Block(statements) => {
                for statement in statements {
                    if self.exec_statement(statement)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Stmt::Return(value) => {
                if let Some(value) = value {
                    self.eval(value)?;
                }
                Ok(true)
            }
            Stmt::Func(name, params, body, is_proc) => {
                let mut code = Vec::new();
                let mut compiler = Compiler { code: &mut code };
                compiler.statement(body)?;
                compiler.emit(Op::Return);
                self.functions.insert(
                    name.clone(),
                    Function { params: params.clone(), code, is_proc: *is_proc },
                );
                Ok(false)
            }
        }
    }

    fn eval(&mut self, expr: &Expr) -> Result<f64, String> {
        self.steps += 1;
        if self.steps > 10_000_000 {
            return Err("program ran too long".to_string());
        }
        match expr {
            Expr::Num(value) => Ok(*value),
            Expr::Str(_) => Ok(0.0),
            Expr::Var(name) => Ok(*self.globals.get(name).unwrap_or(&0.0)),
            Expr::Unary(op, operand) => {
                let value = self.eval(operand)?;
                Ok(match op.as_str() {
                    "-" => -value,
                    "!" => (!truthy(value)) as i32 as f64,
                    _ => value,
                })
            }
            Expr::Binary(op, left, right) => {
                if op == "&&" {
                    let l = self.eval(left)?;
                    if !truthy(l) {
                        return Ok(0.0);
                    }
                    return Ok(truthy(self.eval(right)?) as i32 as f64);
                }
                if op == "||" {
                    let l = self.eval(left)?;
                    if truthy(l) {
                        return Ok(1.0);
                    }
                    return Ok(truthy(self.eval(right)?) as i32 as f64);
                }
                let l = self.eval(left)?;
                let r = self.eval(right)?;
                Ok(match op.as_str() {
                    "+" => l + r,
                    "-" => l - r,
                    "*" => l * r,
                    "/" => {
                        if r == 0.0 {
                            return Err("division by zero".to_string());
                        }
                        l / r
                    }
                    "%" => l % r,
                    "^" => l.powf(r),
                    "==" => (l == r) as i32 as f64,
                    "!=" => (l != r) as i32 as f64,
                    "<" => (l < r) as i32 as f64,
                    "<=" => (l <= r) as i32 as f64,
                    ">" => (l > r) as i32 as f64,
                    ">=" => (l >= r) as i32 as f64,
                    _ => 0.0,
                })
            }
            Expr::Assign(name, op, value) => {
                let right = self.eval(value)?;
                let current = *self.globals.get(name).unwrap_or(&0.0);
                let result = match op.as_str() {
                    "=" => right,
                    "+=" => current + right,
                    "-=" => current - right,
                    "*=" => current * right,
                    "/=" => current / right,
                    "%=" => current % right,
                    _ => right,
                };
                self.globals.insert(name.clone(), result);
                Ok(result)
            }
            Expr::Call(name, args) => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(arg)?);
                }
                self.call(name, values)
            }
            Expr::IncDec(name, increment, prefix) => {
                let old = *self.globals.get(name).unwrap_or(&0.0);
                let new = if *increment { old + 1.0 } else { old - 1.0 };
                self.globals.insert(name.clone(), new);
                Ok(if *prefix { new } else { old })
            }
        }
    }

    fn call(&mut self, name: &str, args: Vec<f64>) -> Result<f64, String> {
        match name {
            "sin" => return Ok(args.first().copied().unwrap_or(0.0).sin()),
            "cos" => return Ok(args.first().copied().unwrap_or(0.0).cos()),
            "tan" => return Ok(args.first().copied().unwrap_or(0.0).tan()),
            "atan" => return Ok(args.first().copied().unwrap_or(0.0).atan()),
            "asin" => return Ok(args.first().copied().unwrap_or(0.0).asin()),
            "acos" => return Ok(args.first().copied().unwrap_or(0.0).acos()),
            "sinh" => return Ok(args.first().copied().unwrap_or(0.0).sinh()),
            "cosh" => return Ok(args.first().copied().unwrap_or(0.0).cosh()),
            "tanh" => return Ok(args.first().copied().unwrap_or(0.0).tanh()),
            "log" => return Ok(args.first().copied().unwrap_or(0.0).ln()),
            "log10" => return Ok(args.first().copied().unwrap_or(0.0).log10()),
            "exp" => return Ok(args.first().copied().unwrap_or(0.0).exp()),
            "sqrt" => return Ok(args.first().copied().unwrap_or(0.0).sqrt()),
            "int" => return Ok(args.first().copied().unwrap_or(0.0).trunc()),
            "abs" => return Ok(args.first().copied().unwrap_or(0.0).abs()),
            _ => {}
        }
        let Some(function) = self.functions.get(name).cloned() else {
            return Err(format!("undefined function {name}"));
        };
        if function.params.len() != args.len() {
            return Err(format!(
                "{}: expected {} arguments, got {}",
                name,
                function.params.len(),
                args.len()
            ));
        }
        let saved: Vec<(String, Option<f64>)> = function
            .params
            .iter()
            .map(|param| (param.clone(), self.globals.get(param).copied()))
            .collect();
        for (param, value) in function.params.iter().zip(args) {
            self.globals.insert(param.clone(), value);
        }
        let mut vm =
            Vm { hoc: self, code: function.code, pc: 0, stack: Vec::new(), returned: None };
        let result = vm.run();
        let returned = vm.returned;
        for (param, value) in saved {
            match value {
                Some(value) => {
                    self.globals.insert(param, value);
                }
                None => {
                    self.globals.remove(&param);
                }
            }
        }
        result?;
        Ok(if function.is_proc { 0.0 } else { returned.unwrap_or(0.0) })
    }
}

struct Vm<'a> {
    hoc: &'a mut Hoc,
    code: Vec<Op>,
    pc: usize,
    stack: Vec<f64>,
    returned: Option<f64>,
}

impl Vm<'_> {
    fn run(&mut self) -> Result<(), String> {
        let limit = self.code.len().saturating_mul(1_000_000).max(1_000_000);
        let mut executed = 0usize;
        while self.pc < self.code.len() {
            executed += 1;
            if executed > limit {
                return Err("function ran too long".to_string());
            }
            let op = self.code[self.pc].clone();
            self.pc += 1;
            match op {
                Op::Const(value) => self.stack.push(value),
                Op::Load(name) => self.stack.push(*self.hoc.globals.get(&name).unwrap_or(&0.0)),
                Op::Store(name, operator) => {
                    let value = self.stack.pop().unwrap_or(0.0);
                    let current = *self.hoc.globals.get(&name).unwrap_or(&0.0);
                    let result = match operator.as_str() {
                        "=" => value,
                        "+=" => current + value,
                        "-=" => current - value,
                        "*=" => current * value,
                        "/=" => current / value,
                        "%=" => current % value,
                        _ => value,
                    };
                    self.hoc.globals.insert(name, result);
                    self.stack.push(result);
                }
                Op::Unary(op) => {
                    let value = self.stack.pop().unwrap_or(0.0);
                    self.stack.push(match op.as_str() {
                        "-" => -value,
                        "!" => (!truthy(value)) as i32 as f64,
                        _ => value,
                    });
                }
                Op::Binary(op) => {
                    let right = self.stack.pop().unwrap_or(0.0);
                    let left = self.stack.pop().unwrap_or(0.0);
                    self.stack.push(binary(&op, left, right)?);
                }
                Op::IncDec(name, increment, prefix) => {
                    let old = *self.hoc.globals.get(&name).unwrap_or(&0.0);
                    let new = if increment { old + 1.0 } else { old - 1.0 };
                    self.hoc.globals.insert(name, new);
                    self.stack.push(if prefix { new } else { old });
                }
                Op::Jmp(target) => self.pc = target,
                Op::Jz(target) => {
                    let value = self.stack.pop().unwrap_or(0.0);
                    if !truthy(value) {
                        self.pc = target;
                    }
                }
                Op::Call(name, argc) => {
                    let at = self.stack.len().saturating_sub(argc);
                    let args: Vec<f64> = self.stack.split_off(at);
                    let value = self.hoc.call(&name, args)?;
                    self.stack.push(value);
                }
                Op::Pop => {
                    self.stack.pop();
                }
                Op::Print => {
                    let value = self.stack.pop().unwrap_or(0.0);
                    self.hoc.output.push(format_number(value));
                }
                Op::Return => {
                    self.returned = self.stack.pop();
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

struct Compiler<'a> {
    code: &'a mut Vec<Op>,
}

impl Compiler<'_> {
    fn emit(&mut self, op: Op) -> usize {
        self.code.push(op);
        self.code.len() - 1
    }

    fn statement(&mut self, statement: &Stmt) -> Result<(), String> {
        match statement {
            Stmt::Expr(expr) => {
                self.expr(expr)?;
                self.emit(Op::Pop);
            }
            Stmt::Print(values) => {
                for value in values {
                    self.expr(value)?;
                    self.emit(Op::Print);
                }
            }
            Stmt::If(condition, then, otherwise) => {
                self.expr(condition)?;
                let jump_else = self.emit(Op::Jz(0));
                self.statement(then)?;
                if let Some(otherwise) = otherwise {
                    let jump_end = self.emit(Op::Jmp(0));
                    let else_at = self.code.len();
                    if let Op::Jz(target) = &mut self.code[jump_else] {
                        *target = else_at;
                    }
                    self.statement(otherwise)?;
                    let end = self.code.len();
                    if let Op::Jmp(target) = &mut self.code[jump_end] {
                        *target = end;
                    }
                } else {
                    let end = self.code.len();
                    if let Op::Jz(target) = &mut self.code[jump_else] {
                        *target = end;
                    }
                }
            }
            Stmt::While(condition, body) => {
                let start = self.code.len();
                self.expr(condition)?;
                let exit = self.emit(Op::Jz(0));
                self.statement(body)?;
                self.emit(Op::Jmp(start));
                let end = self.code.len();
                if let Op::Jz(target) = &mut self.code[exit] {
                    *target = end;
                }
            }
            Stmt::For(init, condition, post, body) => {
                self.statement(init)?;
                let start = self.code.len();
                self.expr(condition)?;
                let exit = self.emit(Op::Jz(0));
                self.statement(body)?;
                self.statement(post)?;
                self.emit(Op::Jmp(start));
                let end = self.code.len();
                if let Op::Jz(target) = &mut self.code[exit] {
                    *target = end;
                }
            }
            Stmt::Block(statements) => {
                for statement in statements {
                    self.statement(statement)?;
                }
            }
            Stmt::Return(value) => {
                match value {
                    Some(value) => self.expr(value)?,
                    None => {
                        self.emit(Op::Const(0.0));
                    }
                }
                self.emit(Op::Return);
            }
            Stmt::Func(_, _, _, _) => {
                return Err("nested function definitions are not supported".to_string());
            }
        }
        Ok(())
    }

    fn expr(&mut self, expr: &Expr) -> Result<(), String> {
        match expr {
            Expr::Num(value) => {
                self.emit(Op::Const(*value));
            }
            Expr::Str(text) => {
                let value: f64 = text.parse().unwrap_or(0.0);
                self.emit(Op::Const(value));
            }
            Expr::Var(name) => {
                self.emit(Op::Load(name.clone()));
            }
            Expr::Unary(op, operand) => {
                self.expr(operand)?;
                self.emit(Op::Unary(op.clone()));
            }
            Expr::Binary(op, left, right) => {
                self.expr(left)?;
                self.expr(right)?;
                self.emit(Op::Binary(op.clone()));
            }
            Expr::Assign(name, op, value) => {
                self.expr(value)?;
                self.emit(Op::Store(name.clone(), op.clone()));
            }
            Expr::Call(name, args) => {
                for arg in args {
                    self.expr(arg)?;
                }
                self.emit(Op::Call(name.clone(), args.len()));
            }
            Expr::IncDec(name, increment, prefix) => {
                self.emit(Op::IncDec(name.clone(), *increment, *prefix));
            }
        }
        Ok(())
    }
}

fn truthy(value: f64) -> bool {
    value != 0.0
}

fn binary(op: &str, left: f64, right: f64) -> Result<f64, String> {
    Ok(match op {
        "+" => left + right,
        "-" => left - right,
        "*" => left * right,
        "/" => {
            if right == 0.0 {
                return Err("division by zero".to_string());
            }
            left / right
        }
        "%" => left % right,
        "^" => left.powf(right),
        "==" => (left == right) as i32 as f64,
        "!=" => (left != right) as i32 as f64,
        "<" => (left < right) as i32 as f64,
        "<=" => (left <= right) as i32 as f64,
        ">" => (left > right) as i32 as f64,
        ">=" => (left >= right) as i32 as f64,
        "&&" => (truthy(left) && truthy(right)) as i32 as f64,
        "||" => (truthy(left) || truthy(right)) as i32 as f64,
        _ => 0.0,
    })
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value:.12}").trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut interpreter = Hoc::new();
    if args.is_empty() {
        let mut source = String::new();
        use std::io::Read;
        if std::io::stdin().read_to_string(&mut source).is_err() {
            let _ = writeln!(err, "hoc: cannot read stdin");
            return 1;
        }
        return run_source(&mut interpreter, &source, out, err);
    }
    let mut status = 0;
    for file in args.iter().filter(|a| !a.starts_with('-')) {
        match std::fs::read_to_string(file) {
            Ok(source) => {
                let code = run_source(&mut interpreter, &source, out, err);
                if code != 0 {
                    status = code;
                }
            }
            Err(e) => {
                let _ = writeln!(err, "hoc: {file}: {e}");
                status = 1;
            }
        }
    }
    status
}

fn run_source(hoc: &mut Hoc, source: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    // Split at top-level newlines so a file behaves like a session; the
    // parser handles both, and this keeps an error from hiding earlier work.
    let mut last = 0;
    let mut depth = 0i32;
    let chars: Vec<char> = source.chars().collect();
    let mut pieces = Vec::new();
    let mut in_string = false;
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '"' => in_string = !in_string,
            '{' if !in_string => depth += 1,
            '}' if !in_string => depth -= 1,
            '\n' if !in_string && depth == 0 => {
                pieces.push(chars[last..=i].iter().collect::<String>());
                last = i + 1;
            }
            _ => {}
        }
    }
    if last < chars.len() {
        pieces.push(chars[last..].iter().collect());
    }
    for piece in pieces {
        if piece.trim().is_empty() {
            continue;
        }
        match hoc.run(&piece) {
            Ok(lines) => {
                for line in lines {
                    let _ = writeln!(out, "{line}");
                }
            }
            Err(e) => {
                let _ = writeln!(err, "hoc: {e}");
                return 1;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_and_variables() {
        let mut hoc = Hoc::new();
        let out = hoc.run("x = 3; y = 4; print x*y+1;").unwrap();
        assert_eq!(out, vec!["13"]);
    }

    #[test]
    fn recursive_factorial() {
        let mut hoc = Hoc::new();
        let out = hoc
            .run("func fact(n) { if (n <= 1) return 1; return n * fact(n-1); }\nprint fact(6);\n")
            .unwrap();
        assert_eq!(out, vec!["720"]);
    }

    #[test]
    fn while_loop() {
        let mut hoc = Hoc::new();
        let out = hoc.run("i = 0; s = 0; while (i < 5) { i++; s += i; } print s;").unwrap();
        assert_eq!(out, vec!["15"]);
    }
}
