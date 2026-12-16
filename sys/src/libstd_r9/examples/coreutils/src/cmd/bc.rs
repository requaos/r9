//! `bc` — an arbitrary-precision calculator (`bc(1)`).
//!
//! The infix language: expressions with `+ - * / % ^`, comparisons,
//! assignments, `if`, `while`, `for`, `print`, `scale`, `ibase`, `obase`,
//! `sqrt` and `length`.  Numbers are [`crate::big::BigDec`]; division
//! truncates to `scale` places as the donor's does.

use std::collections::HashMap;
use std::io::{BufRead, Write};

use crate::big::{BigDec, BigInt};

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(String),
    Name(String),
    String(String),
    Symbol(String),
    End,
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    let characters: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character.is_whitespace() {
            index += 1;
            continue;
        }
        if character == '#' {
            while index < characters.len() && characters[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if character == '/' && characters.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < characters.len()
                && !(characters[index] == '*' && characters[index + 1] == '/')
            {
                index += 1;
            }
            index = (index + 2).min(characters.len());
            continue;
        }
        if character.is_ascii_digit()
            || (character == '.' && characters.get(index + 1).is_some_and(|c| c.is_ascii_digit()))
        {
            let start = index;
            while index < characters.len()
                && (characters[index].is_ascii_alphanumeric() || characters[index] == '.')
            {
                index += 1;
            }
            tokens.push(Token::Number(characters[start..index].iter().collect()));
            continue;
        }
        if character.is_ascii_alphabetic() || character == '_' {
            let start = index;
            while index < characters.len()
                && (characters[index].is_ascii_alphanumeric() || characters[index] == '_')
            {
                index += 1;
            }
            tokens.push(Token::Name(characters[start..index].iter().collect()));
            continue;
        }
        if character == '"' {
            index += 1;
            let mut text = String::new();
            while index < characters.len() && characters[index] != '"' {
                if characters[index] == '\\'
                    && let Some(&next) = characters.get(index + 1)
                {
                    text.push(match next {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => other,
                    });
                    index += 2;
                    continue;
                }
                text.push(characters[index]);
                index += 1;
            }
            if index >= characters.len() {
                return Err("unterminated string".into());
            }
            index += 1;
            tokens.push(Token::String(text));
            continue;
        }
        let pair: String = characters[index..(index + 2).min(characters.len())].iter().collect();
        if ["==", "!=", "<=", ">=", "&&", "||", "++", "--"].contains(&pair.as_str()) {
            tokens.push(Token::Symbol(pair));
            index += 2;
            continue;
        }
        if "+-*/%^=<>!(),;{}".contains(character) {
            tokens.push(Token::Symbol(character.to_string()));
            index += 1;
            continue;
        }
        return Err(format!("unexpected character {character:?}"));
    }
    tokens.push(Token::End);
    Ok(tokens)
}

#[derive(Clone, Debug)]
enum Expr {
    Number(String),
    Variable(String),
    Assign(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Unary(String, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Clone, Debug)]
enum Statement {
    Expression(Expr),
    Print(Vec<PrintItem>),
    If(Expr, Box<Statement>, Option<Box<Statement>>),
    While(Expr, Box<Statement>),
    For(Option<Expr>, Option<Expr>, Option<Expr>, Box<Statement>),
    Block(Vec<Statement>),
    Break,
    Continue,
    Quit,
}

#[derive(Clone, Debug)]
enum PrintItem {
    Text(String),
    Value(Expr),
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn next(&mut self) -> Token {
        let token = self.tokens[self.index].clone();
        self.index += 1;
        token
    }

    fn symbol(&mut self, expected: &str) -> Result<(), String> {
        match self.next() {
            Token::Symbol(symbol) if symbol == expected => Ok(()),
            other => Err(format!("expected {expected}, saw {other:?}")),
        }
    }

    fn accepting(&mut self, expected: &str) -> bool {
        if matches!(self.peek(), Token::Symbol(symbol) if symbol == expected) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn program(&mut self) -> Result<Vec<Statement>, String> {
        let mut statements = Vec::new();
        while !matches!(self.peek(), Token::End) {
            if self.accepting(";") || self.accepting("\n") {
                continue;
            }
            statements.push(self.statement()?);
            self.accepting(";");
        }
        Ok(statements)
    }

    fn statement(&mut self) -> Result<Statement, String> {
        if self.accepting("{") {
            let mut statements = Vec::new();
            while !self.accepting("}") {
                if matches!(self.peek(), Token::End) {
                    return Err("missing }".into());
                }
                if self.accepting(";") || self.accepting("\n") {
                    continue;
                }
                statements.push(self.statement()?);
                self.accepting(";");
            }
            return Ok(Statement::Block(statements));
        }
        if let Token::Name(name) = self.peek().clone() {
            match name.as_str() {
                "if" => {
                    self.next();
                    self.symbol("(")?;
                    let condition = self.expression()?;
                    self.symbol(")")?;
                    let then = Box::new(self.statement()?);
                    self.accepting(";");
                    let otherwise = if matches!(self.peek(), Token::Name(word) if word == "else") {
                        self.next();
                        Some(Box::new(self.statement()?))
                    } else {
                        None
                    };
                    return Ok(Statement::If(condition, then, otherwise));
                }
                "while" => {
                    self.next();
                    self.symbol("(")?;
                    let condition = self.expression()?;
                    self.symbol(")")?;
                    let body = Box::new(self.statement()?);
                    return Ok(Statement::While(condition, body));
                }
                "for" => {
                    self.next();
                    self.symbol("(")?;
                    let initial = if self.accepting(";") {
                        None
                    } else {
                        let expression = self.expression()?;
                        self.symbol(";")?;
                        Some(expression)
                    };
                    let condition = if self.accepting(";") {
                        None
                    } else {
                        let expression = self.expression()?;
                        self.symbol(";")?;
                        Some(expression)
                    };
                    let increment = if self.accepting(")") {
                        None
                    } else {
                        let expression = self.expression()?;
                        self.symbol(")")?;
                        Some(expression)
                    };
                    let body = Box::new(self.statement()?);
                    return Ok(Statement::For(initial, condition, increment, body));
                }
                "break" => {
                    self.next();
                    return Ok(Statement::Break);
                }
                "continue" => {
                    self.next();
                    return Ok(Statement::Continue);
                }
                "quit" => {
                    self.next();
                    return Ok(Statement::Quit);
                }
                "print" => {
                    self.next();
                    let mut items = Vec::new();
                    loop {
                        if matches!(self.peek(), Token::End) {
                            break;
                        }
                        if let Token::Symbol(symbol) = self.peek()
                            && (symbol == ";" || symbol == "}")
                        {
                            break;
                        }
                        if let Token::String(text) = self.peek().clone() {
                            self.next();
                            items.push(PrintItem::Text(text));
                        } else {
                            items.push(PrintItem::Value(self.expression()?));
                        }
                        if !self.accepting(",") {
                            break;
                        }
                    }
                    return Ok(Statement::Print(items));
                }
                _ => {}
            }
        }
        Ok(Statement::Expression(self.expression()?))
    }

    fn expression(&mut self) -> Result<Expr, String> {
        self.assignment()
    }

    fn assignment(&mut self) -> Result<Expr, String> {
        if let Token::Name(name) = self.peek().clone()
            && matches!(self.tokens.get(self.index + 1), Some(Token::Symbol(symbol)) if symbol == "=")
        {
            self.next();
            self.next();
            let value = self.assignment()?;
            return Ok(Expr::Assign(name, Box::new(value)));
        }
        self.or()
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut left = self.and()?;
        while matches!(self.peek(), Token::Symbol(symbol) if symbol == "||") {
            self.next();
            let right = self.and()?;
            left = Expr::Binary("||".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut left = self.comparison()?;
        while matches!(self.peek(), Token::Symbol(symbol) if symbol == "&&") {
            self.next();
            let right = self.comparison()?;
            left = Expr::Binary("&&".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let mut left = self.additive()?;
        while let Token::Symbol(symbol) = self.peek()
            && ["==", "!=", "<", "<=", ">", ">="].contains(&symbol.as_str())
        {
            let operator = symbol.clone();
            self.next();
            let right = self.additive()?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.multiplicative()?;
        while let Token::Symbol(symbol) = self.peek()
            && (symbol == "+" || symbol == "-")
        {
            let operator = symbol.clone();
            self.next();
            let right = self.multiplicative()?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.power()?;
        while let Token::Symbol(symbol) = self.peek()
            && ["*", "/", "%"].contains(&symbol.as_str())
        {
            let operator = symbol.clone();
            self.next();
            let right = self.power()?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn power(&mut self) -> Result<Expr, String> {
        let left = self.unary()?;
        if self.accepting("^") {
            let right = self.power()?;
            return Ok(Expr::Binary("^".into(), Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if let Token::Symbol(symbol) = self.peek()
            && (symbol == "-" || symbol == "!" || symbol == "+")
        {
            let operator = symbol.clone();
            self.next();
            let value = self.unary()?;
            return Ok(Expr::Unary(operator, Box::new(value)));
        }
        if let Token::Symbol(symbol) = self.peek()
            && (symbol == "++" || symbol == "--")
        {
            let operator = symbol.clone();
            self.next();
            let value = self.unary()?;
            return Ok(match value {
                Expr::Variable(name) => Expr::Assign(
                    name.clone(),
                    Box::new(Expr::Binary(
                        if operator == "++" { "+".into() } else { "-".into() },
                        Box::new(Expr::Variable(name)),
                        Box::new(Expr::Number("1".into())),
                    )),
                ),
                _ => return Err("increment needs a variable".into()),
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Token::Number(text) => Ok(Expr::Number(text)),
            Token::Name(name) => {
                if self.accepting("(") {
                    let mut arguments = Vec::new();
                    if !self.accepting(")") {
                        loop {
                            arguments.push(self.expression()?);
                            if self.accepting(")") {
                                break;
                            }
                            self.symbol(",")?;
                        }
                    }
                    Ok(Expr::Call(name, arguments))
                } else {
                    Ok(Expr::Variable(name))
                }
            }
            Token::Symbol(symbol) if symbol == "(" => {
                let expression = self.expression()?;
                self.symbol(")")?;
                Ok(expression)
            }
            other => Err(format!("unexpected token {other:?}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Normal,
    Break,
    Continue,
    Quit,
}

struct Machine<'a> {
    variables: HashMap<String, BigDec>,
    scale: usize,
    ibase: u32,
    obase: u32,
    out: &'a mut dyn Write,
}

impl Machine<'_> {
    fn variable(&mut self, name: &str) -> BigDec {
        match name {
            "scale" => BigDec::from_i64(self.scale as i64, 0),
            "ibase" => BigDec::from_i64(i64::from(self.ibase), 0),
            "obase" => BigDec::from_i64(i64::from(self.obase), 0),
            _ => self.variables.get(name).cloned().unwrap_or_else(|| BigDec::zero(0)),
        }
    }

    fn evaluate(&mut self, expression: &Expr) -> Result<BigDec, String> {
        match expression {
            Expr::Number(text) => parse_number(text, self.ibase),
            Expr::Variable(name) => Ok(self.variable(name)),
            Expr::Assign(name, value) => {
                let value = self.evaluate(value)?;
                match name.as_str() {
                    "scale" => {
                        self.scale = value.to_i64().unwrap_or(0).max(0) as usize;
                    }
                    "ibase" => {
                        let base = value.to_i64().unwrap_or(10);
                        self.ibase = base.clamp(2, 36) as u32;
                    }
                    "obase" => {
                        let base = value.to_i64().unwrap_or(10);
                        self.obase = base.clamp(2, 36) as u32;
                    }
                    _ => {
                        self.variables.insert(name.clone(), value.clone());
                    }
                }
                Ok(value)
            }
            Expr::Unary(operator, value) => {
                let value = self.evaluate(value)?;
                match operator.as_str() {
                    "-" => Ok(value.negate()),
                    "!" => Ok(BigDec::from_i64(i64::from(value.is_zero()), 0)),
                    "+" => Ok(value),
                    _ => Err(format!("bad unary {operator}")),
                }
            }
            Expr::Binary(operator, left, right) => {
                if operator == "&&" {
                    let left = self.evaluate(left)?;
                    if left.is_zero() {
                        return Ok(BigDec::from_i64(0, 0));
                    }
                    let right = self.evaluate(right)?;
                    return Ok(BigDec::from_i64(i64::from(!right.is_zero()), 0));
                }
                if operator == "||" {
                    let left = self.evaluate(left)?;
                    if !left.is_zero() {
                        return Ok(BigDec::from_i64(1, 0));
                    }
                    let right = self.evaluate(right)?;
                    return Ok(BigDec::from_i64(i64::from(!right.is_zero()), 0));
                }
                let left = self.evaluate(left)?;
                let right = self.evaluate(right)?;
                match operator.as_str() {
                    "+" => Ok(left.add(&right)),
                    "-" => Ok(left.sub(&right)),
                    "*" => Ok(left.mul(&right, self.scale)),
                    "/" => left.div(&right, self.scale),
                    "%" => left.modulo(&right, self.scale),
                    "^" => {
                        let exponent = right.to_i64().ok_or("exponent is not an integer")?;
                        left.pow(exponent, self.scale)
                    }
                    "==" => Ok(boolean(left.cmp(&right) == std::cmp::Ordering::Equal)),
                    "!=" => Ok(boolean(left.cmp(&right) != std::cmp::Ordering::Equal)),
                    "<" => Ok(boolean(left.cmp(&right) == std::cmp::Ordering::Less)),
                    "<=" => Ok(boolean(left.cmp(&right) != std::cmp::Ordering::Greater)),
                    ">" => Ok(boolean(left.cmp(&right) == std::cmp::Ordering::Greater)),
                    ">=" => Ok(boolean(left.cmp(&right) != std::cmp::Ordering::Less)),
                    other => Err(format!("bad operator {other}")),
                }
            }
            Expr::Call(name, arguments) => match name.as_str() {
                "sqrt" => {
                    let value = self.evaluate(arguments.first().ok_or("sqrt needs a value")?)?;
                    value.sqrt(self.scale)
                }
                "length" => {
                    let value = self.evaluate(arguments.first().ok_or("length needs a value")?)?;
                    let text = value.abs().to_string();
                    let digits =
                        text.chars().filter(|character| character.is_ascii_digit()).count();
                    Ok(BigDec::from_i64(digits as i64, 0))
                }
                "scale" => {
                    let value = self.evaluate(arguments.first().ok_or("scale needs a value")?)?;
                    Ok(BigDec::from_i64(value.scale as i64, 0))
                }
                other => Err(format!("unknown function {other}")),
            },
        }
    }

    fn execute(&mut self, statement: &Statement) -> Result<Flow, String> {
        match statement {
            Statement::Expression(expression) => {
                let value = self.evaluate(expression)?;
                if !matches!(expression, Expr::Assign(..)) {
                    let _ = writeln!(self.out, "{}", self.format(&value));
                }
                Ok(Flow::Normal)
            }
            Statement::Print(items) => {
                for item in items {
                    match item {
                        PrintItem::Text(text) => {
                            let _ = write!(self.out, "{text}");
                        }
                        PrintItem::Value(expression) => {
                            let value = self.evaluate(expression)?;
                            let _ = write!(self.out, "{}", self.format(&value));
                        }
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::If(condition, then, otherwise) => {
                if !self.evaluate(condition)?.is_zero() {
                    self.execute(then)
                } else if let Some(otherwise) = otherwise {
                    self.execute(otherwise)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Statement::While(condition, body) => {
                while !self.evaluate(condition)?.is_zero() {
                    match self.execute(body)? {
                        Flow::Break => break,
                        Flow::Quit => return Ok(Flow::Quit),
                        _ => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::For(initial, condition, increment, body) => {
                if let Some(initial) = initial {
                    self.evaluate(initial)?;
                }
                loop {
                    if let Some(condition) = condition
                        && self.evaluate(condition)?.is_zero()
                    {
                        break;
                    }
                    match self.execute(body)? {
                        Flow::Break => break,
                        Flow::Quit => return Ok(Flow::Quit),
                        _ => {}
                    }
                    if let Some(increment) = increment {
                        self.evaluate(increment)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::Block(statements) => {
                for statement in statements {
                    match self.execute(statement)? {
                        Flow::Normal => {}
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::Break => Ok(Flow::Break),
            Statement::Continue => Ok(Flow::Continue),
            Statement::Quit => Ok(Flow::Quit),
        }
    }

    fn format(&self, value: &BigDec) -> String {
        if self.obase == 10 {
            return value.to_string();
        }
        format_in_base(value, self.obase)
    }
}

fn boolean(value: bool) -> BigDec {
    BigDec::from_i64(i64::from(value), 0)
}

fn parse_number(text: &str, base: u32) -> Result<BigDec, String> {
    if base == 10 {
        return BigDec::parse(text);
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let mut value = BigInt::zero();
    for character in whole.chars() {
        let digit = character.to_digit(base).ok_or_else(|| format!("bad digit {character}"))?;
        value = value.mul(&BigInt::from_i64(i64::from(base)));
        value = value.add(&BigInt::from_i64(i64::from(digit)));
    }
    if fraction.is_empty() {
        return Ok(BigDec { value, scale: 0 });
    }
    for character in fraction.chars() {
        let digit = character.to_digit(base).ok_or_else(|| format!("bad digit {character}"))?;
        value = value.mul(&BigInt::from_i64(i64::from(base)));
        value = value.add(&BigInt::from_i64(i64::from(digit)));
    }
    let denominator = BigInt::from_i64(i64::from(base)).pow(fraction.len() as u32);
    let integer = BigDec { value, scale: 0 };
    integer.div(&BigDec { value: denominator, scale: 0 }, fraction.len())
}

pub(crate) fn format_in_base(value: &BigDec, base: u32) -> String {
    let mut out = String::new();
    let negative = value.value.is_negative();
    let digits = "0123456789abcdefghijklmnopqrstuvwxyz";
    let (integer, _) = value
        .value
        .abs()
        .div_rem(&crate::big::power_of_ten(value.scale))
        .unwrap_or((BigInt::zero(), BigInt::zero()));
    let mut integer = integer;
    if integer.is_zero() {
        out.push('0');
    } else {
        let mut pieces = Vec::new();
        while !integer.is_zero() {
            let (quotient, remainder) =
                integer.div_rem(&BigInt::from_i64(i64::from(base))).expect("base is not zero");
            pieces.push(digits.as_bytes()[remainder.to_i64().unwrap_or(0) as usize] as char);
            integer = quotient;
        }
        out.extend(pieces.iter().rev());
    }
    if negative {
        out.insert(0, '-');
    }
    out
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            let _ = writeln!(err, "usage: bc [file ...]");
            return 2;
        }
    }
    let mut session = Session::new(out);
    // bc(1): the named files first, then the standard input.
    for name in args {
        let mut file = match std::fs::File::open(name) {
            Ok(file) => std::io::BufReader::new(file),
            Err(error) => {
                let _ = writeln!(err, "bc: can't open {name}: {error}");
                return 1;
            }
        };
        if session.feed(&mut file, err) == Fed::Quit {
            return session.status(err);
        }
    }
    session.feed(stdin, err);
    session.status(err)
}

#[derive(PartialEq, Eq)]
enum Fed {
    End,
    Quit,
}

/// bc read a line at a time: each complete statement runs, and its answer
/// is written, before the next line is read; a statement that runs on
/// (an open brace, a trailing operator) waits for more lines.
struct Session<'a> {
    machine: Machine<'a>,
    pending: String,
    failed: bool,
}

enum Compiled {
    Complete(Vec<Statement>),
    Incomplete,
    Error(String),
}

fn compile(source: &str) -> Compiled {
    let tokens = match lex(source) {
        Ok(tokens) => tokens,
        Err(error) if error == "unterminated string" => return Compiled::Incomplete,
        Err(error) => return Compiled::Error(error),
    };
    if open_comment(source) {
        return Compiled::Incomplete;
    }
    let mut parser = Parser { tokens, index: 0 };
    match parser.program() {
        Ok(statements) => Compiled::Complete(statements),
        Err(_) if parser.index + 1 >= parser.tokens.len() => Compiled::Incomplete,
        Err(error) => Compiled::Error(error),
    }
}

fn open_comment(source: &str) -> bool {
    source.rfind("/*").is_some_and(|open| !source[open..].contains("*/"))
}

impl<'a> Session<'a> {
    fn new(out: &'a mut dyn Write) -> Session<'a> {
        Session {
            machine: Machine { variables: HashMap::new(), scale: 0, ibase: 10, obase: 10, out },
            pending: String::new(),
            failed: false,
        }
    }

    fn feed(&mut self, input: &mut dyn BufRead, err: &mut dyn Write) -> Fed {
        let mut line = Vec::new();
        loop {
            match crate::text::next_line(input, &mut line) {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    let _ = writeln!(err, "bc: {error}");
                    self.failed = true;
                    break;
                }
            }
            self.pending.push_str(&String::from_utf8_lossy(&line));
            self.pending.push('\n');
            let compiled = compile(&self.pending);
            if matches!(compiled, Compiled::Incomplete) {
                continue;
            }
            self.pending.clear();
            let quit = self.run(compiled, err);
            let _ = self.machine.out.flush();
            if quit {
                return Fed::Quit;
            }
        }
        Fed::End
    }

    /// Run a compiled chunk; `true` when it says `quit`.
    fn run(&mut self, compiled: Compiled, err: &mut dyn Write) -> bool {
        let statements = match compiled {
            Compiled::Complete(statements) => statements,
            Compiled::Incomplete => return false,
            Compiled::Error(error) => {
                let _ = writeln!(err, "bc: {error}");
                self.failed = true;
                return false;
            }
        };
        for statement in statements {
            match self.machine.execute(&statement) {
                Ok(Flow::Quit) => return true,
                Ok(_) => {}
                Err(error) => {
                    let _ = writeln!(err, "bc: {error}");
                    self.failed = true;
                    return false;
                }
            }
        }
        false
    }

    /// The exit status, after the last lines: one still waiting for its end
    /// is an error.
    fn status(&mut self, err: &mut dyn Write) -> i32 {
        if !self.pending.trim().is_empty() {
            let pending = std::mem::take(&mut self.pending);
            let compiled = match compile(&pending) {
                Compiled::Incomplete => Compiled::Error("unexpected end of input".into()),
                other => other,
            };
            self.run(compiled, err);
        }
        let _ = self.machine.out.flush();
        i32::from(self.failed)
    }
}

pub fn execute(source: &str, out: &mut dyn Write) -> Result<(), String> {
    let tokens = lex(source)?;
    let mut parser = Parser { tokens, index: 0 };
    let statements = parser.program()?;
    let mut machine = Machine { variables: HashMap::new(), scale: 0, ibase: 10, obase: 10, out };
    for statement in statements {
        match machine.execute(&statement)? {
            Flow::Quit => break,
            Flow::Normal | Flow::Break | Flow::Continue => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bc(source: &str) -> String {
        let mut out = Vec::new();
        execute(source, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn arithmetic_and_scale() {
        assert_eq!(bc("1+2\n"), "3\n");
        assert_eq!(bc("10/3\n"), "3\n");
        assert_eq!(bc("scale=4\n10/3\n"), "3.3333\n");
        assert_eq!(bc("2^10\n"), "1024\n");
        assert_eq!(bc("scale=2\n2.5*2\n"), "5.0\n");
        assert_eq!(bc("scale=5\nsqrt(2)\n"), "1.41421\n");
        assert_eq!(bc("7%3\n"), "1\n");
        assert_eq!(bc("-3+1\n"), "-2\n");
    }

    #[test]
    fn variables_control_flow_and_print() {
        assert_eq!(bc("x=5\nx*2\n"), "10\n");
        assert_eq!(bc("if (1 < 2) 3\n"), "3\n");
        assert_eq!(bc("i=0\nwhile (i < 3) { i; i=i+1 }\n"), "0\n1\n2\n");
        assert_eq!(bc("for (i=0; i<3; i=i+1) i\n"), "0\n1\n2\n");
        assert_eq!(bc("print \"x=\", 4, \"\\n\"\n"), "x=4\n");
        assert_eq!(bc("x=1; x=2; x\n"), "2\n");
        assert_eq!(bc("length(1234)\n"), "4\n");
    }

    #[test]
    fn each_line_is_answered_before_the_next_is_read() {
        let out = crate::text::feed::Shared::default();
        let mut stdin = crate::text::feed::Feed::new(
            &[b"1+2\n", b"x=2\n", b"while (x > 0) {\n", b"x; x=x-1\n", b"}\n", b"quit\n", b"9\n"],
            &out,
        );
        assert_eq!(run(&[], &mut stdin, &mut out.clone(), &mut Vec::new()), 0);
        let seen = stdin.seen.borrow();
        assert_eq!(seen[1], "3\n");
        assert_eq!(seen[4], "3\n", "the loop waits for its brace");
        assert_eq!(seen[5], "3\n2\n1\n");
        assert_eq!(seen.len(), 6, "nothing is read after quit");
    }

    #[test]
    fn a_bad_line_is_reported_and_the_next_still_runs() {
        let mut stdin = std::io::Cursor::new(b"1 ) 2\n4\n".to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&[], &mut stdin, &mut out, &mut err), 1);
        assert_eq!(out, b"4\n");
        assert!(!err.is_empty());
    }

    #[test]
    fn comments_and_bad_input() {
        assert_eq!(bc("/* hi */ 1+1\n"), "2\n");
        assert!(execute("1+", &mut Vec::new()).is_err());
        assert!(execute("sqrt(\"x\")", &mut Vec::new()).is_err());
    }
}
