//! `awk` — the pattern-action language (`awk(1)`).
//!
//! A working subset of Plan 9's awk: `BEGIN`/`END`, patterns (including
//! ranges and `/re/`), actions, `-F`, `-v`, fields, associative arrays,
//! `if`/`else`, `while`, C-style `for`, `for (k in a)`, `print`,
//! `printf`, `sub`, `gsub`, `split`, `length`, `substr`, `index`,
//! `sprintf`, `int`, `sqrt`, `toupper` and `tolower`.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};

use crate::regex::Regex;

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64),
    Text(String),
    Regex(String),
    Name(String),
    Symbol(String),
    Newline,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Previous {
    None,
    Value,
    Operator,
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    let characters: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut previous = Previous::None;
    let mut depth = 0usize;
    while index < characters.len() {
        let character = characters[index];
        if character == '\n' {
            index += 1;
            if depth == 0 && previous != Previous::Operator {
                tokens.push(Token::Newline);
                previous = Previous::Operator;
            }
            continue;
        }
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
                        '\\' => '\\',
                        '"' => '"',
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
            tokens.push(Token::Text(text));
            previous = Previous::Value;
            continue;
        }
        if character.is_ascii_digit()
            || (character == '.' && characters.get(index + 1).is_some_and(|c| c.is_ascii_digit()))
        {
            let start = index;
            while index < characters.len()
                && (characters[index].is_ascii_digit() || characters[index] == '.')
            {
                index += 1;
            }
            let text: String = characters[start..index].iter().collect();
            tokens.push(Token::Number(text.parse().map_err(|_| format!("bad number {text}"))?));
            previous = Previous::Value;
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
            previous = Previous::Value;
            continue;
        }
        if character == '/' && previous != Previous::Value {
            index += 1;
            let mut pattern = String::new();
            while index < characters.len() && characters[index] != '/' {
                if characters[index] == '\\'
                    && let Some(&next) = characters.get(index + 1)
                {
                    pattern.push('\\');
                    pattern.push(next);
                    index += 2;
                    continue;
                }
                pattern.push(characters[index]);
                index += 1;
            }
            if index >= characters.len() {
                return Err("unterminated regular expression".into());
            }
            index += 1;
            tokens.push(Token::Regex(pattern));
            previous = Previous::Value;
            continue;
        }
        let pair: String = characters[index..(index + 2).min(characters.len())].iter().collect();
        let three: String = characters[index..(index + 3).min(characters.len())].iter().collect();
        if [
            "+=", "-=", "*=", "/=", "%=", "^=", "==", "!=", "<=", ">=", "&&", "||", "++", "--",
            "!~", "**", ">>",
        ]
        .contains(&pair.as_str())
        {
            if pair == "**" {
                tokens.push(Token::Symbol("^".into()));
            } else {
                tokens.push(Token::Symbol(pair));
            }
            index += 2;
            previous = Previous::Operator;
            continue;
        }
        if three == ">>=" {
            tokens.push(Token::Symbol(">".into()));
            index += 3;
            previous = Previous::Operator;
            continue;
        }
        if "{}()[],;+-*/%^!<>=~?:$|".contains(character) {
            match character {
                '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            tokens.push(Token::Symbol(character.to_string()));
            index += 1;
            previous = if matches!(character, ')' | ']' | '$') {
                if character == '$' { Previous::Operator } else { Previous::Value }
            } else {
                Previous::Operator
            };
            continue;
        }
        return Err(format!("unexpected character {character:?}"));
    }
    tokens.push(Token::End);
    Ok(tokens)
}

#[derive(Clone, Debug)]
enum Expr {
    Number(f64),
    Text(String),
    Regex(String),
    Field(Box<Expr>),
    Variable(String),
    Array(String, Box<Expr>),
    Assign(String, String, Box<Expr>),
    AssignArray(String, Box<Expr>, String, Box<Expr>),
    AssignField(Box<Expr>, Box<Expr>),
    IncrementArray(String, Box<Expr>, f64, bool),
    IncrementField(Box<Expr>, f64, bool),
    Binary(String, Box<Expr>, Box<Expr>),
    Unary(String, Box<Expr>),
    Match(bool, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Increment(String, f64, bool),
    In(String, Box<Expr>),
}

/// Where a `print` writes: the default output, a file (created or
/// appended to), or a command's standard input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Redirect {
    Write,
    Append,
    Pipe,
}

#[derive(Clone, Debug)]
enum Statement {
    Expression(Expr),
    Print(Vec<Expr>, bool, Option<(Redirect, Box<Expr>)>),
    If(Expr, Box<Statement>, Option<Box<Statement>>),
    While(Expr, Box<Statement>),
    DoWhile(Box<Statement>, Expr),
    For(Option<Expr>, Option<Expr>, Option<Expr>, Box<Statement>),
    ForIn(String, String, Box<Statement>),
    Block(Vec<Statement>),
    Next,
    Exit(Option<Expr>),
    Delete(String, Option<Expr>),
    Break,
    Continue,
}

#[derive(Clone, Debug)]
enum Pattern {
    Expression(Expr),
    Range(Expr, Expr),
}

#[derive(Clone, Debug)]
struct Rule {
    pattern: Option<Pattern>,
    action: Option<Vec<Statement>>,
}

#[derive(Default)]
struct Program {
    begin: Vec<Statement>,
    end: Vec<Statement>,
    rules: Vec<Rule>,
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    /// One past the last token an expression may read: a `print` stops
    /// its operands where its redirection begins.
    limit: usize,
}

/// What `peek` answers past [`Parser::limit`].
static END: Token = Token::End;

impl Parser {
    fn peek(&self) -> &Token {
        if self.index >= self.limit {
            return &END;
        }
        &self.tokens[self.index]
    }

    fn next(&mut self) -> Token {
        let token = self.tokens[self.index].clone();
        self.index += 1;
        token
    }

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Token::Newline)
            || matches!(self.peek(), Token::Symbol(symbol) if symbol == ";")
        {
            self.index += 1;
        }
    }

    /// Where a `print`'s output redirection begins, if it has one: the
    /// first `>`, `>>` or `|` outside parentheses and brackets, so
    /// `print (a > b)` is a comparison and `print a > "f"` a redirect.
    fn redirection_at(&self) -> Option<usize> {
        let mut depth = 0i32;
        let mut at = self.index;
        while let Some(token) = self.tokens.get(at) {
            match token {
                Token::End | Token::Newline => return None,
                Token::Symbol(symbol) if symbol == ";" || symbol == "}" || symbol == "{" => {
                    return None;
                }
                Token::Symbol(symbol) if symbol == "(" || symbol == "[" => depth += 1,
                Token::Symbol(symbol) if symbol == ")" || symbol == "]" => depth -= 1,
                Token::Symbol(symbol)
                    if depth == 0 && (symbol == ">" || symbol == ">>" || symbol == "|") =>
                {
                    return Some(at);
                }
                _ => {}
            }
            at += 1;
        }
        None
    }

    fn accepting(&mut self, expected: &str) -> bool {        if matches!(self.peek(), Token::Symbol(symbol) if symbol == expected) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn symbol(&mut self, expected: &str) -> Result<(), String> {
        while matches!(self.peek(), Token::Newline) {
            self.index += 1;
        }
        if self.accepting(expected) {
            Ok(())
        } else {
            Err(format!("expected {expected}, saw {:?}", self.peek()))
        }
    }

    fn program(&mut self) -> Result<Program, String> {
        let mut program = Program::default();
        self.skip_separators();
        while !matches!(self.peek(), Token::End) {
            if let Token::Name(keyword) = self.peek().clone() {
                if keyword == "BEGIN" {
                    self.next();
                    self.symbol("{")?;
                    program.begin.extend(self.block_body()?);
                    self.skip_separators();
                    continue;
                }
                if keyword == "END" {
                    self.next();
                    self.symbol("{")?;
                    program.end.extend(self.block_body()?);
                    self.skip_separators();
                    continue;
                }
            }
            if self.accepting("{") {
                let action = self.block_body()?;
                program.rules.push(Rule { pattern: None, action: Some(action) });
                self.skip_separators();
                continue;
            }
            let pattern = self.expression()?;
            let pattern = if self.accepting(",") {
                let second = self.expression()?;
                Pattern::Range(pattern, second)
            } else {
                Pattern::Expression(pattern)
            };
            let action = if self.accepting("{") { Some(self.block_body()?) } else { None };
            program.rules.push(Rule { pattern: Some(pattern), action });
            self.skip_separators();
        }
        Ok(program)
    }

    fn block_body(&mut self) -> Result<Vec<Statement>, String> {
        let mut statements = Vec::new();
        loop {
            self.skip_separators();
            if self.accepting("}") {
                break;
            }
            if matches!(self.peek(), Token::End) {
                return Err("missing }".into());
            }
            statements.push(self.statement()?);
        }
        Ok(statements)
    }

    fn statement(&mut self) -> Result<Statement, String> {
        self.skip_separators();
        if self.accepting("{") {
            return Ok(Statement::Block(self.block_body()?));
        }
        if let Token::Name(keyword) = self.peek().clone() {
            match keyword.as_str() {
                "if" => {
                    self.next();
                    self.symbol("(")?;
                    let condition = self.expression()?;
                    self.symbol(")")?;
                    self.skip_separators();
                    let then = Box::new(self.statement()?);
                    self.skip_separators();
                    let otherwise = if matches!(self.peek(), Token::Name(word) if word == "else") {
                        self.next();
                        self.skip_separators();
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
                    self.skip_separators();
                    let body = Box::new(self.statement()?);
                    return Ok(Statement::While(condition, body));
                }
                "do" => {
                    self.next();
                    self.skip_separators();
                    let body = Box::new(self.statement()?);
                    self.skip_separators();
                    if !matches!(self.next(), Token::Name(word) if word == "while") {
                        return Err("expected while".into());
                    }
                    self.symbol("(")?;
                    let condition = self.expression()?;
                    self.symbol(")")?;
                    return Ok(Statement::DoWhile(body, condition));
                }
                "for" => {
                    self.next();
                    self.symbol("(")?;
                    if let Token::Name(variable) = self.peek().clone()
                        && matches!(self.tokens.get(self.index + 1), Some(Token::Name(word)) if word == "in")
                    {
                        self.next();
                        self.next();
                        let array = match self.next() {
                            Token::Name(name) => name,
                            other => return Err(format!("expected array, saw {other:?}")),
                        };
                        self.symbol(")")?;
                        self.skip_separators();
                        let body = Box::new(self.statement()?);
                        return Ok(Statement::ForIn(variable, array, body));
                    }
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
                    self.skip_separators();
                    let body = Box::new(self.statement()?);
                    return Ok(Statement::For(initial, condition, increment, body));
                }
                "print" | "printf" => {
                    self.next();
                    let printf = keyword == "printf";
                    let redirect_at = self.redirection_at();
                    let saved = self.limit;
                    if let Some(at) = redirect_at {
                        self.limit = at;
                    }
                    let mut items = Vec::new();
                    loop {
                        if matches!(self.peek(), Token::Newline | Token::End)
                            || matches!(self.peek(), Token::Symbol(symbol) if symbol == ";" || symbol == "}")
                        {
                            break;
                        }
                        items.push(self.expression()?);
                        if !self.accepting(",") {
                            break;
                        }
                    }
                    self.limit = saved;
                    let redirect = match redirect_at {
                        Some(at) => {
                            self.index = at;
                            let kind = match self.next() {
                                Token::Symbol(symbol) if symbol == ">" => Redirect::Write,
                                Token::Symbol(symbol) if symbol == ">>" => Redirect::Append,
                                Token::Symbol(symbol) if symbol == "|" => Redirect::Pipe,
                                other => {
                                    return Err(format!("expected a redirection, saw {other:?}"));
                                }
                            };
                            Some((kind, Box::new(self.expression()?)))
                        }
                        None => None,
                    };
                    return Ok(Statement::Print(items, printf, redirect));
                }
                "next" => {
                    self.next();
                    return Ok(Statement::Next);
                }
                "exit" => {
                    self.next();
                    let value = if matches!(self.peek(), Token::Newline | Token::End)
                        || matches!(self.peek(), Token::Symbol(symbol) if symbol == ";" || symbol == "}")
                    {
                        None
                    } else {
                        Some(self.expression()?)
                    };
                    return Ok(Statement::Exit(value));
                }
                "delete" => {
                    self.next();
                    let name = match self.next() {
                        Token::Name(name) => name,
                        other => return Err(format!("expected array, saw {other:?}")),
                    };
                    let key = if self.accepting("[") {
                        let key = self.expression()?;
                        self.symbol("]")?;
                        Some(key)
                    } else {
                        None
                    };
                    return Ok(Statement::Delete(name, key));
                }
                "break" => {
                    self.next();
                    return Ok(Statement::Break);
                }
                "continue" => {
                    self.next();
                    return Ok(Statement::Continue);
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
        if let Token::Name(name) = self.peek().clone() {
            let saved = self.index;
            self.next();
            if self.accepting("[") {
                let key = self.expression()?;
                self.symbol("]")?;
                if let Token::Symbol(operator) = self.peek().clone()
                    && ["=", "+=", "-=", "*=", "/=", "%=", "^="].contains(&operator.as_str())
                {
                    self.next();
                    let value = self.assignment()?;
                    return Ok(Expr::AssignArray(name, Box::new(key), operator, Box::new(value)));
                }
                self.index = saved;
                return self.ternary();
            }
            if let Some(Token::Symbol(operator)) = self.tokens.get(self.index)
                && ["=", "+=", "-=", "*=", "/=", "%=", "^="].contains(&operator.as_str())
            {
                let operator = operator.clone();
                self.next();
                let value = self.assignment()?;
                return Ok(Expr::Assign(name, operator, Box::new(value)));
            }
            self.index = saved;
        }
        if matches!(self.peek(), Token::Symbol(symbol) if symbol == "$") {
            let saved = self.index;
            self.next();
            let index = self.unary()?;
            if let Token::Symbol(operator) = self.peek().clone()
                && ["=", "+=", "-=", "*=", "/=", "%=", "^="].contains(&operator.as_str())
            {
                self.next();
                let value = self.assignment()?;
                let value = if operator == "=" {
                    value
                } else {
                    Expr::Binary(
                        operator.trim_end_matches('=').to_string(),
                        Box::new(Expr::Field(Box::new(index.clone()))),
                        Box::new(value),
                    )
                };
                return Ok(Expr::AssignField(Box::new(index), Box::new(value)));
            }
            self.index = saved;
        }
        self.ternary()
    }

    fn ternary(&mut self) -> Result<Expr, String> {
        let condition = self.or()?;
        if self.accepting("?") {
            let then = self.assignment()?;
            self.symbol(":")?;
            let otherwise = self.assignment()?;
            return Ok(Expr::Ternary(Box::new(condition), Box::new(then), Box::new(otherwise)));
        }
        Ok(condition)
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut left = self.and()?;
        while self.accepting("||") {
            let right = self.and()?;
            left = Expr::Binary("||".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut left = self.membership()?;
        while self.accepting("&&") {
            let right = self.membership()?;
            left = Expr::Binary("&&".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn membership(&mut self) -> Result<Expr, String> {
        let left = self.match_expression()?;
        if matches!(self.peek(), Token::Name(word) if word == "in") {
            self.next();
            let array = match self.next() {
                Token::Name(name) => name,
                other => return Err(format!("expected array, saw {other:?}")),
            };
            return Ok(Expr::In(array, Box::new(left)));
        }
        Ok(left)
    }

    fn match_expression(&mut self) -> Result<Expr, String> {
        let mut left = self.comparison()?;
        loop {
            let negated = if self.accepting("~") {
                false
            } else if self.accepting("!~") {
                true
            } else {
                break;
            };
            let right = self.comparison()?;
            left = Expr::Match(negated, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let mut left = self.concatenation()?;
        while let Token::Symbol(operator) = self.peek()
            && ["==", "!=", "<", "<=", ">", ">="].contains(&operator.as_str())
        {
            let operator = operator.clone();
            self.next();
            let right = self.concatenation()?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn concatenation(&mut self) -> Result<Expr, String> {
        let mut left = self.additive()?;
        while self.starts_expression() {
            let right = self.additive()?;
            left = Expr::Binary("concat".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn starts_expression(&self) -> bool {
        matches!(self.peek(), Token::Number(_) | Token::Text(_) | Token::Regex(_) | Token::Name(_))
            || matches!(self.peek(), Token::Symbol(symbol) if symbol == "$" || symbol == "(" || symbol == "!" || symbol == "-")
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.multiplicative()?;
        while let Token::Symbol(operator) = self.peek()
            && (operator == "+" || operator == "-")
        {
            let operator = operator.clone();
            self.next();
            let right = self.multiplicative()?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        while let Token::Symbol(operator) = self.peek()
            && ["*", "/", "%"].contains(&operator.as_str())
        {
            let operator = operator.clone();
            self.next();
            let right = self.unary()?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if let Token::Symbol(operator) = self.peek()
            && (operator == "-" || operator == "+" || operator == "!")
        {
            let operator = operator.clone();
            self.next();
            let value = self.unary()?;
            return Ok(Expr::Unary(operator, Box::new(value)));
        }
        if let Token::Symbol(operator) = self.peek()
            && (operator == "++" || operator == "--")
        {
            let delta = if operator == "++" { 1.0 } else { -1.0 };
            self.next();
            let name = match self.next() {
                Token::Name(name) => name,
                other => return Err(format!("increment needs a variable, saw {other:?}")),
            };
            return Ok(Expr::Increment(name, delta, true));
        }
        self.power()
    }

    fn power(&mut self) -> Result<Expr, String> {
        let left = self.postfix()?;
        if self.accepting("^") {
            let right = self.unary()?;
            return Ok(Expr::Binary("^".into(), Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let value = self.primary()?;
        if let Token::Symbol(operator) = self.peek()
            && (operator == "++" || operator == "--")
        {
            let delta = if operator == "++" { 1.0 } else { -1.0 };
            let operator = operator.clone();
            self.next();
            let _ = operator;
            match value {
                Expr::Variable(name) => return Ok(Expr::Increment(name, delta, false)),
                Expr::Array(name, key) => return Ok(Expr::IncrementArray(name, key, delta, false)),
                Expr::Field(index) => return Ok(Expr::IncrementField(index, delta, false)),
                _ => return Err("increment needs a variable".into()),
            }
        }
        Ok(value)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        self.skip_newlines();
        match self.next() {
            Token::Number(number) => Ok(Expr::Number(number)),
            Token::Text(text) => Ok(Expr::Text(text)),
            Token::Regex(pattern) => Ok(Expr::Regex(pattern)),
            Token::Symbol(symbol) if symbol == "(" => {
                let expression = self.expression()?;
                self.symbol(")")?;
                Ok(expression)
            }
            Token::Symbol(symbol) if symbol == "$" => {
                let value = self.unary()?;
                Ok(Expr::Field(Box::new(value)))
            }
            Token::Name(name) => {
                if self.accepting("[") {
                    let key = self.expression()?;
                    self.symbol("]")?;
                    return Ok(Expr::Array(name, Box::new(key)));
                }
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
                    return Ok(Expr::Call(name, arguments));
                }
                Ok(Expr::Variable(name))
            }
            other => Err(format!("unexpected token {other:?}")),
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Token::Newline) {
            self.index += 1;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Number(f64),
    Text(String),
    Array(BTreeMap<String, Value>),
}

impl Value {
    fn truthy(&self) -> bool {
        match self {
            Value::Number(number) => *number != 0.0,
            Value::Text(text) => !text.is_empty(),
            Value::Array(_) => false,
        }
    }

    fn number(&self) -> f64 {
        match self {
            Value::Number(number) => *number,
            Value::Text(text) => text.trim().parse().unwrap_or(0.0),
            Value::Array(_) => 0.0,
        }
    }

    fn text(&self) -> String {
        match self {
            Value::Number(number) => {
                if number.fract() == 0.0 && number.abs() < 1e16 {
                    format!("{}", *number as i64)
                } else {
                    format!("{number}")
                }
            }
            Value::Text(text) => text.clone(),
            Value::Array(_) => String::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuleFlow {
    Continue,
    Next,
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Normal,
    Next,
    Break,
    Continue,
    Exit,
}

struct Interpreter<'a> {
    variables: HashMap<String, Value>,
    fields: Vec<String>,
    record: String,
    fs: Option<char>,
    nr: i64,
    fnr: i64,
    filename: String,
    ranges: Vec<bool>,
    sinks: HashMap<String, Sink>,
    out: &'a mut dyn Write,
    exit_requested: bool,
}

/// A redirection's other end, kept open for the program's life.
enum Sink {
    File(std::fs::File),
    Pipe(std::process::Child),
}

impl Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            Sink::File(file) => file.write_all(bytes),
            Sink::Pipe(child) => match child.stdin.as_mut() {
                Some(stdin) => stdin.write_all(bytes),
                None => Ok(()),
            },
        }
    }

    fn close(self) {
        match self {
            Sink::File(mut file) => {
                let _ = file.flush();
            }
            Sink::Pipe(mut child) => {
                drop(child.stdin.take());
                let _ = child.wait();
            }
        }
    }
}

impl Interpreter<'_> {
    fn variable(&self, name: &str) -> Value {
        match name {
            "NR" => Value::Number(self.nr as f64),
            "FNR" => Value::Number(self.fnr as f64),
            "NF" => Value::Number((self.fields.len().saturating_sub(1)) as f64),
            "FS" => Value::Text(self.fs.map(String::from).unwrap_or_else(|| " ".into())),
            "OFS" => self.variables.get("OFS").cloned().unwrap_or(Value::Text(" ".into())),
            "ORS" => self.variables.get("ORS").cloned().unwrap_or(Value::Text("\n".into())),
            "FILENAME" => Value::Text(self.filename.clone()),
            _ => self.variables.get(name).cloned().unwrap_or(Value::Number(0.0)),
        }
    }

    fn set_variable(&mut self, name: &str, value: Value) {
        self.variables.insert(name.to_string(), value);
    }

    fn array(&mut self, name: &str) -> &mut BTreeMap<String, Value> {
        let entry =
            self.variables.entry(name.to_string()).or_insert_with(|| Value::Array(BTreeMap::new()));
        if !matches!(entry, Value::Array(_)) {
            *entry = Value::Array(BTreeMap::new());
        }
        match entry {
            Value::Array(array) => array,
            _ => unreachable!(),
        }
    }

    fn field(&self, index: usize) -> Value {
        if index == 0 {
            return Value::Text(self.record.clone());
        }
        self.fields.get(index).cloned().map(Value::Text).unwrap_or(Value::Number(0.0))
    }

    fn set_field(&mut self, index: usize, value: &Value) {
        if index == 0 {
            self.record = value.text();
            self.split_record();
            return;
        }
        while self.fields.len() <= index {
            self.fields.push(String::new());
        }
        self.fields[index] = value.text();
        self.record = self.fields[1..].join(" ");
    }

    fn split_record(&mut self) {
        let fields: Vec<String> = match self.fs {
            Some(separator) if separator != ' ' => {
                self.record.split(separator).map(str::to_string).collect()
            }
            _ => self.record.split_whitespace().map(str::to_string).collect(),
        };
        self.fields.clear();
        self.fields.push(self.record.clone());
        self.fields.extend(fields);
    }

    fn evaluate(&mut self, expression: &Expr) -> Result<Value, String> {
        match expression {
            Expr::Number(number) => Ok(Value::Number(*number)),
            Expr::Text(text) => Ok(Value::Text(text.clone())),
            Expr::Regex(pattern) => {
                let regex = Regex::new(pattern)?;
                Ok(Value::Number(f64::from(regex.is_match(&self.record))))
            }
            Expr::Field(index) => {
                let index = self.evaluate(index)?.number().max(0.0) as usize;
                Ok(self.field(index))
            }
            Expr::Variable(name) => Ok(self.variable(name)),
            Expr::Array(name, key) => {
                let key = self.evaluate(key)?.text();
                let value = self
                    .variables
                    .get(name)
                    .and_then(|value| match value {
                        Value::Array(array) => array.get(&key).cloned(),
                        _ => None,
                    })
                    .unwrap_or(Value::Number(0.0));
                Ok(value)
            }
            Expr::Assign(name, operator, value) => {
                let value = self.evaluate(value)?;
                let result = if operator == "=" {
                    value
                } else {
                    let current = self.variable(name);
                    let left = current.number();
                    let right = value.number();
                    Value::Number(match operator.as_str() {
                        "+=" => left + right,
                        "-=" => left - right,
                        "*=" => left * right,
                        "/=" => left / right,
                        "%=" => left % right,
                        "^=" => left.powf(right),
                        _ => return Err(format!("bad assignment {operator}")),
                    })
                };
                self.set_variable(name, result.clone());
                Ok(result)
            }
            Expr::AssignArray(name, key, operator, value) => {
                let key = self.evaluate(key)?.text();
                let value = self.evaluate(value)?;
                let result = if operator == "=" {
                    value
                } else {
                    let current = self
                        .variables
                        .get(name)
                        .and_then(|value| match value {
                            Value::Array(array) => array.get(&key).cloned(),
                            _ => None,
                        })
                        .unwrap_or(Value::Number(0.0));
                    let (left, right) = (current.number(), value.number());
                    Value::Number(match operator.as_str() {
                        "+=" => left + right,
                        "-=" => left - right,
                        "*=" => left * right,
                        "/=" => left / right,
                        "%=" => left % right,
                        "^=" => left.powf(right),
                        _ => return Err(format!("bad assignment {operator}")),
                    })
                };
                self.array(name).insert(key, result.clone());
                Ok(result)
            }
            Expr::AssignField(index, value) => {
                let index = self.evaluate(index)?.number().max(0.0) as usize;
                let value = self.evaluate(value)?;
                self.set_field(index, &value);
                Ok(value)
            }
            Expr::IncrementArray(name, key, delta, prefix) => {
                let key = self.evaluate(key)?.text();
                let current = self
                    .variables
                    .get(name)
                    .and_then(|value| match value {
                        Value::Array(array) => array.get(&key).cloned(),
                        _ => None,
                    })
                    .unwrap_or(Value::Number(0.0))
                    .number();
                let updated = current + delta;
                self.array(name).insert(key, Value::Number(updated));
                Ok(Value::Number(if *prefix { updated } else { current }))
            }
            Expr::IncrementField(index, delta, prefix) => {
                let index = self.evaluate(index)?.number().max(0.0) as usize;
                let current = self.field(index).number();
                let updated = current + delta;
                self.set_field(index, &Value::Number(updated));
                Ok(Value::Number(if *prefix { updated } else { current }))
            }
            Expr::Increment(name, delta, prefix) => {
                let current = self.variable(name).number();
                let updated = current + delta;
                self.set_variable(name, Value::Number(updated));
                Ok(Value::Number(if *prefix { updated } else { current }))
            }
            Expr::Unary(operator, value) => {
                let value = self.evaluate(value)?;
                Ok(match operator.as_str() {
                    "-" => Value::Number(-value.number()),
                    "+" => Value::Number(value.number()),
                    "!" => Value::Number(f64::from(!value.truthy())),
                    _ => return Err(format!("bad unary {operator}")),
                })
            }
            Expr::Binary(operator, left, right) => {
                if operator == "&&" {
                    let left = self.evaluate(left)?;
                    if !left.truthy() {
                        return Ok(Value::Number(0.0));
                    }
                    let right = self.evaluate(right)?;
                    return Ok(Value::Number(f64::from(right.truthy())));
                }
                if operator == "||" {
                    let left = self.evaluate(left)?;
                    if left.truthy() {
                        return Ok(Value::Number(1.0));
                    }
                    let right = self.evaluate(right)?;
                    return Ok(Value::Number(f64::from(right.truthy())));
                }
                let left = self.evaluate(left)?;
                let right = self.evaluate(right)?;
                if operator == "concat" {
                    return Ok(Value::Text(format!("{}{}", left.text(), right.text())));
                }
                if ["==", "!=", "<", "<=", ">", ">="].contains(&operator.as_str()) {
                    let ordering = compare(&left, &right);
                    let result = match operator.as_str() {
                        "==" => ordering == std::cmp::Ordering::Equal,
                        "!=" => ordering != std::cmp::Ordering::Equal,
                        "<" => ordering == std::cmp::Ordering::Less,
                        "<=" => ordering != std::cmp::Ordering::Greater,
                        ">" => ordering == std::cmp::Ordering::Greater,
                        _ => ordering != std::cmp::Ordering::Less,
                    };
                    return Ok(Value::Number(f64::from(result)));
                }
                let (left_number, right_number) = (left.number(), right.number());
                Ok(Value::Number(match operator.as_str() {
                    "+" => left_number + right_number,
                    "-" => left_number - right_number,
                    "*" => left_number * right_number,
                    "/" => left_number / right_number,
                    "%" => left_number % right_number,
                    "^" => left_number.powf(right_number),
                    other => return Err(format!("bad operator {other}")),
                }))
            }
            Expr::Match(negated, left, right) => {
                let left = self.evaluate(left)?.text();
                let pattern = match right.as_ref() {
                    Expr::Regex(pattern) => pattern.clone(),
                    other => self.evaluate(other)?.text(),
                };
                let regex = Regex::new(&pattern)?;
                let matched = regex.is_match(&left);
                Ok(Value::Number(f64::from(matched != *negated)))
            }
            Expr::Ternary(condition, then, otherwise) => {
                let condition = self.evaluate(condition)?;
                if condition.truthy() { self.evaluate(then) } else { self.evaluate(otherwise) }
            }
            Expr::In(array, key) => {
                let key = self.evaluate(key)?.text();
                let found = self.variables.get(array).is_some_and(|value| match value {
                    Value::Array(array) => array.contains_key(&key),
                    _ => false,
                });
                Ok(Value::Number(f64::from(found)))
            }
            Expr::Call(name, arguments) => self.call(name, arguments),
        }
    }

    fn call(&mut self, name: &str, arguments: &[Expr]) -> Result<Value, String> {
        match name {
            "length" => {
                if let Some(argument) = arguments.first() {
                    Ok(Value::Number(self.evaluate(argument)?.text().chars().count() as f64))
                } else {
                    Ok(Value::Number(self.record.chars().count() as f64))
                }
            }
            "substr" => {
                let text = self.evaluate(arguments.first().ok_or("substr needs a string")?)?.text();
                let start = self.evaluate(arguments.get(1).ok_or("substr needs a start")?)?.number()
                    as usize;
                let length = arguments
                    .get(2)
                    .map(|argument| self.evaluate(argument).map(|value| value.number() as usize))
                    .transpose()?
                    .unwrap_or(usize::MAX);
                let characters: Vec<char> = text.chars().collect();
                let start = start.saturating_sub(1).min(characters.len());
                let end = (start + length).min(characters.len());
                Ok(Value::Text(characters[start..end].iter().collect()))
            }
            "index" => {
                let haystack =
                    self.evaluate(arguments.first().ok_or("index needs a string")?)?.text();
                let needle = self.evaluate(arguments.get(1).ok_or("index needs a string")?)?.text();
                let position = haystack
                    .find(&needle)
                    .map(|byte| haystack[..byte].chars().count() as f64 + 1.0);
                Ok(Value::Number(position.unwrap_or(0.0)))
            }
            "split" => {
                let text = self.evaluate(arguments.first().ok_or("split needs a string")?)?.text();
                let array = match arguments.get(1) {
                    Some(Expr::Variable(name)) => name.clone(),
                    _ => return Err("split needs an array".into()),
                };
                let pattern = match arguments.get(2) {
                    Some(argument) => self.evaluate(argument)?.text(),
                    None => self.variable("FS").text(),
                };
                let pieces = if pattern == " " {
                    text.split_whitespace().map(str::to_string).collect::<Vec<_>>()
                } else if pattern.is_empty() {
                    text.chars().map(|c| c.to_string()).collect()
                } else if pattern.chars().count() == 1 {
                    text.split(pattern.chars().next().expect("one")).map(str::to_string).collect()
                } else {
                    let regex = Regex::new(&pattern)?;
                    let mut pieces = Vec::new();
                    let mut rest = text.as_str();
                    loop {
                        match regex.find(rest) {
                            Some((start, end)) => {
                                pieces.push(rest[..start].to_string());
                                if start == end {
                                    if let Some(ch) = rest.chars().next() {
                                        let next_idx = ch.len_utf8();
                                        rest = &rest[next_idx..];
                                    } else {
                                        break;
                                    }
                                } else {
                                    rest = &rest[end..];
                                }
                            }
                            None => {
                                pieces.push(rest.to_string());
                                break;
                            }
                        }
                    }
                    pieces
                };
                self.set_variable(&array, Value::Array(BTreeMap::new()));
                let array_ref = self.array(&array);
                for (index, piece) in pieces.iter().enumerate() {
                    array_ref.insert((index + 1).to_string(), Value::Text(piece.clone()));
                }
                Ok(Value::Number(pieces.len() as f64))
            }
            "sub" | "gsub" => {
                let pattern = match arguments.first() {
                    Some(Expr::Regex(pattern)) => pattern.clone(),
                    Some(argument) => self.evaluate(argument)?.text(),
                    None => return Err("sub needs a regular expression".into()),
                };
                let replacement =
                    self.evaluate(arguments.get(1).ok_or("sub needs a replacement")?)?.text();
                let regex = Regex::new(&pattern)?;
                let (text, count) = if name == "gsub" {
                    let (text, count) =
                        crate::regex::replace_all(&regex, &self.record, &replacement);
                    (text, count)
                } else {
                    let (text, found) =
                        crate::regex::replace_first(&regex, &self.record, &replacement);
                    (text, usize::from(found))
                };
                match arguments.get(2) {
                    Some(Expr::Field(index)) => {
                        let index = self.evaluate(index)?.number() as usize;
                        self.set_field(index, &Value::Text(text));
                    }
                    Some(Expr::Variable(variable)) => {
                        self.set_variable(variable, Value::Text(text));
                    }
                    Some(Expr::Array(variable, key)) => {
                        let key = self.evaluate(key)?.text();
                        self.array(variable).insert(key, Value::Text(text));
                    }
                    Some(_) => return Err("sub target must be a field or a variable".into()),
                    None => {
                        self.record = text;
                        self.split_record();
                    }
                }
                Ok(Value::Number(count as f64))
            }
            "sprintf" => {
                let format =
                    self.evaluate(arguments.first().ok_or("sprintf needs a format")?)?.text();
                let values = arguments[1..]
                    .iter()
                    .map(|argument| self.evaluate(argument))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Value::Text(format_values(&format, &values)))
            }
            "int" => Ok(Value::Number(
                self.evaluate(arguments.first().ok_or("int needs a value")?)?.number().trunc(),
            )),
            "sqrt" => Ok(Value::Number(
                self.evaluate(arguments.first().ok_or("sqrt needs a value")?)?.number().sqrt(),
            )),
            "toupper" => Ok(Value::Text(
                self.evaluate(arguments.first().ok_or("toupper needs a value")?)?
                    .text()
                    .to_uppercase(),
            )),
            "tolower" => Ok(Value::Text(
                self.evaluate(arguments.first().ok_or("tolower needs a value")?)?
                    .text()
                    .to_lowercase(),
            )),
            other => Err(format!("unknown function {other}")),
        }
    }

    fn emit(&mut self, kind: Redirect, name: &str, text: &str) -> Result<(), String> {
        if !self.sinks.contains_key(name) {
            let opened = match kind {
                Redirect::Write => {
                    std::fs::File::create(name).map(Sink::File)
                }
                Redirect::Append => std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(name)
                    .map(Sink::File),
                Redirect::Pipe => std::process::Command::new("rc")
                    .arg("-c")
                    .arg(name)
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                    .map(Sink::Pipe),
            };
            match opened {
                Ok(sink) => {
                    self.sinks.insert(name.to_string(), sink);
                }
                Err(error) => return Err(format!("can't open {name}: {error}")),
            }
        }
        let sink = self.sinks.get_mut(name).expect("the sink was just inserted");
        sink.write(text.as_bytes()).map_err(|error| format!("can't write {name}: {error}"))
    }

    /// Flush every redirection and wait for each command a `|` started.
    fn finish(&mut self) {
        for (_, sink) in std::mem::take(&mut self.sinks) {
            sink.close();
        }
    }

    fn execute(&mut self, statement: &Statement) -> Result<Flow, String> {
        match statement {
            Statement::Expression(expression) => {
                self.evaluate(expression)?;
                Ok(Flow::Normal)
            }
            Statement::Print(items, printf, redirect) => {
                let values =
                    items.iter().map(|item| self.evaluate(item)).collect::<Result<Vec<_>, _>>()?;
                let text = if *printf {
                    let format = values.first().map(Value::text).unwrap_or_default();
                    format_values(&format, &values[1..])
                } else {
                    let separator = self.variable("OFS").text();
                    let ending = self.variable("ORS").text();
                    if values.is_empty() {
                        format!("{}{ending}", self.record)
                    } else {
                        let joined =
                            values.iter().map(Value::text).collect::<Vec<_>>().join(&separator);
                        format!("{joined}{ending}")
                    }
                };
                match redirect {
                    None => {
                        let _ = self.out.write_all(text.as_bytes());
                        Ok(Flow::Normal)
                    }
                    Some((kind, target)) => {
                        let name = self.evaluate(target)?.text();
                        self.emit(*kind, &name, &text)?;
                        Ok(Flow::Normal)
                    }
                }
            }
            Statement::If(condition, then, otherwise) => {
                let condition = self.evaluate(condition)?;
                if condition.truthy() {
                    self.execute(then)
                } else if let Some(otherwise) = otherwise {
                    self.execute(otherwise)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Statement::While(condition, body) => {
                while {
                    let value = self.evaluate(condition)?;
                    value.truthy()
                } {
                    match self.execute(body)? {
                        Flow::Break => break,
                        Flow::Exit => return Ok(Flow::Exit),
                        _ => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::DoWhile(body, condition) => {
                loop {
                    match self.execute(body)? {
                        Flow::Break => break,
                        Flow::Exit => return Ok(Flow::Exit),
                        _ => {}
                    }
                    let value = self.evaluate(condition)?;
                    if !value.truthy() {
                        break;
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::For(initial, condition, increment, body) => {
                if let Some(initial) = initial {
                    self.evaluate(initial)?;
                }
                loop {
                    if let Some(condition) = condition {
                        let value = self.evaluate(condition)?;
                        if !value.truthy() {
                            break;
                        }
                    }
                    match self.execute(body)? {
                        Flow::Break => break,
                        Flow::Exit => return Ok(Flow::Exit),
                        _ => {}
                    }
                    if let Some(increment) = increment {
                        self.evaluate(increment)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::ForIn(variable, array, body) => {
                let keys: Vec<String> = self
                    .variables
                    .get(array)
                    .and_then(|value| match value {
                        Value::Array(array) => Some(array.keys().cloned().collect()),
                        _ => None,
                    })
                    .unwrap_or_default();
                for key in keys {
                    self.set_variable(variable, Value::Text(key));
                    match self.execute(body)? {
                        Flow::Break => break,
                        Flow::Exit => return Ok(Flow::Exit),
                        _ => {}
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
            Statement::Next => Ok(Flow::Next),
            Statement::Exit(value) => {
                if let Some(value) = value {
                    self.evaluate(value)?;
                }
                Ok(Flow::Exit)
            }
            Statement::Delete(array, key) => {
                if let Some(key) = key {
                    let key = self.evaluate(key)?.text();
                    self.array(array).remove(&key);
                } else {
                    self.set_variable(array, Value::Array(BTreeMap::new()));
                }
                Ok(Flow::Normal)
            }
            Statement::Break => Ok(Flow::Break),
            Statement::Continue => Ok(Flow::Continue),
        }
    }

    fn run_rule(&mut self, rule: &Rule, index: usize) -> Result<RuleFlow, String> {
        let applies = match &rule.pattern {
            None => true,
            Some(Pattern::Expression(expression)) => {
                let value = self.evaluate(expression)?;
                value.truthy()
            }
            Some(Pattern::Range(start, end)) => {
                let active = self.ranges.get(index).copied().unwrap_or(false);
                if active {
                    let value = self.evaluate(end)?;
                    if value.truthy()
                        && let Some(state) = self.ranges.get_mut(index)
                    {
                        *state = false;
                    }
                    true
                } else {
                    let value = self.evaluate(start)?;
                    if value.truthy() {
                        let value = self.evaluate(end)?;
                        if !value.truthy()
                            && let Some(state) = self.ranges.get_mut(index)
                        {
                            *state = true;
                        }
                        true
                    } else {
                        false
                    }
                }
            }
        };
        if !applies {
            return Ok(RuleFlow::Continue);
        }
        match &rule.action {
            Some(statements) => {
                for statement in statements {
                    match self.execute(statement)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Next => return Ok(RuleFlow::Next),
                        Flow::Exit => {
                            self.exit_requested = true;
                            return Ok(RuleFlow::Exit);
                        }
                        Flow::Break => break,
                    }
                }
                Ok(RuleFlow::Continue)
            }
            None => {
                let ending = self.variable("ORS").text();
                let _ = write!(self.out, "{}{ending}", self.record);
                Ok(RuleFlow::Continue)
            }
        }
    }
}

fn compare(left: &Value, right: &Value) -> std::cmp::Ordering {
    let left_number = left.number();
    let right_number = right.number();
    let left_numeric =
        matches!(left, Value::Number(_)) || left.text().trim().parse::<f64>().is_ok();
    let right_numeric =
        matches!(right, Value::Number(_)) || right.text().trim().parse::<f64>().is_ok();
    if left_numeric && right_numeric {
        left_number.partial_cmp(&right_number).unwrap_or(std::cmp::Ordering::Equal)
    } else {
        left.text().cmp(&right.text())
    }
}

fn format_values(format: &str, values: &[Value]) -> String {
    let mut out = String::new();
    let mut characters = format.chars().peekable();
    let mut next = 0;
    while let Some(character) = characters.next() {
        if character != '%' {
            out.push(character);
            continue;
        }
        if characters.peek() == Some(&'%') {
            characters.next();
            out.push('%');
            continue;
        }
        let mut spec = String::new();
        while let Some(&character) = characters.peek() {
            if "-+ 0#123456789.".contains(character) {
                spec.push(character);
                characters.next();
            } else {
                break;
            }
        }
        let Some(verb) = characters.next() else {
            break;
        };
        let value = values.get(next).cloned().unwrap_or(Value::Number(0.0));
        next += 1;
        let (width, precision) = parse_spec(&spec);
        let text = match verb {
            's' => value.text(),
            'd' | 'i' => format!("{}", value.number() as i64),
            'f' => format!("{:.*}", precision.unwrap_or(6), value.number()),
            'e' => format!("{:.*e}", precision.unwrap_or(6), value.number()),
            'g' => format!("{}", value.number()),
            'c' => char::from_u32(value.number() as u32).unwrap_or('\0').to_string(),
            'x' => format!("{:x}", value.number() as u64),
            'o' => format!("{:o}", value.number() as u64),
            'u' => format!("{}", value.number() as u64),
            other => other.to_string(),
        };
        let width = width.unwrap_or(0);
        if text.len() < width {
            let padding = " ".repeat(width - text.len());
            if spec.contains('-') {
                out.push_str(&text);
                out.push_str(&padding);
            } else {
                out.push_str(&padding);
                out.push_str(&text);
            }
        } else {
            out.push_str(&text);
        }
    }
    out
}

fn parse_spec(spec: &str) -> (Option<usize>, Option<usize>) {
    let (width, precision) = match spec.split_once('.') {
        Some((width, precision)) => (width, Some(precision)),
        None => (spec, None),
    };
    let width = width.chars().filter(char::is_ascii_digit).collect::<String>().parse().ok();
    let precision = precision.and_then(|precision| {
        precision.chars().filter(char::is_ascii_digit).collect::<String>().parse().ok()
    });
    (width, precision)
}

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut separator = None;
    let mut assignments = Vec::new();
    let mut program_text = None;
    let mut program_file = None;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-F" => {
                index += 1;
                match args.get(index).and_then(|value| value.chars().next()) {
                    Some(character) => separator = Some(character),
                    None => {
                        let _ = writeln!(
                            err,
                            "usage: awk [-F fs] [-v var=value] [-f prog] [prog] [file ...]"
                        );
                        return 2;
                    }
                }
            }
            "-v" => {
                index += 1;
                match args.get(index).and_then(|value| value.split_once('=')) {
                    Some((name, value)) => assignments.push((name.to_string(), value.to_string())),
                    None => {
                        let _ = writeln!(
                            err,
                            "usage: awk [-F fs] [-v var=value] [-f prog] [prog] [file ...]"
                        );
                        return 2;
                    }
                }
            }
            "-f" => {
                index += 1;
                match args.get(index) {
                    Some(name) => program_file = Some(name.clone()),
                    None => {
                        let _ = writeln!(
                            err,
                            "usage: awk [-F fs] [-v var=value] [-f prog] [prog] [file ...]"
                        );
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ =
                    writeln!(err, "usage: awk [-F fs] [-v var=value] [-f prog] [prog] [file ...]");
                return 2;
            }
            other => {
                if program_text.is_none() && program_file.is_none() {
                    program_text = Some(other.to_string());
                } else {
                    names.push(other.to_string());
                }
            }
        }
        index += 1;
    }
    let source = if let Some(file) = program_file {
        match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) => {
                let _ = writeln!(err, "awk: {file}: {error}");
                return 1;
            }
        }
    } else {
        match program_text {
            Some(text) => text,
            None => {
                let _ =
                    writeln!(err, "usage: awk [-F fs] [-v var=value] [-f prog] [prog] [file ...]");
                return 2;
            }
        }
    };
    let read_records = match reads_input(&source) {
        Ok(reads) => reads,
        Err(error) => {
            let _ = writeln!(err, "awk: {error}");
            return 1;
        }
    };
    let mut input = String::new();
    if read_records && names.is_empty() {
        if let Err(error) = stdin.read_to_string(&mut input) {
            let _ = writeln!(err, "awk: {error}");
            return 1;
        }
    } else if read_records {
        for name in &names {
            match std::fs::read_to_string(name) {
                Ok(text) => {
                    input.push_str(&text);
                    if !text.ends_with('\n') {
                        input.push('\n');
                    }
                }
                Err(error) => {
                    let _ = writeln!(err, "awk: {name}: {error}");
                    return 1;
                }
            }
        }
    }
    match execute(&source, separator, &assignments, &input, out) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "awk: {error}");
            1
        }
    }
}

/// Whether the program reads records at all: a main rule, or an `END`
/// action that counts them.  A `BEGIN`-only program leaves its input
/// unread (POSIX), so `awk 'BEGIN{…}'` at a terminal does not wait for one.
pub fn reads_input(source: &str) -> Result<bool, String> {
    let tokens = lex(source)?;
    let mut parser = Parser { tokens, index: 0, limit: usize::MAX };
    let program = parser.program()?;
    Ok(!program.rules.is_empty() || !program.end.is_empty())
}

pub fn execute(
    source: &str,
    separator: Option<char>,
    assignments: &[(String, String)],
    input: &str,
    out: &mut dyn Write,
) -> Result<(), String> {    let tokens = lex(source)?;
    let mut parser = Parser { tokens, index: 0, limit: usize::MAX };
    let program = parser.program()?;
    let mut interpreter = Interpreter {
        variables: HashMap::new(),
        fields: vec![String::new()],
        record: String::new(),
        fs: separator,
        nr: 0,
        fnr: 0,
        filename: String::new(),
        ranges: vec![false; program.rules.len()],
        sinks: HashMap::new(),
        out,
        exit_requested: false,
    };
    for (name, value) in assignments {
        interpreter.set_variable(name, Value::Text(value.clone()));
    }
    for statement in &program.begin {
        if interpreter.execute(statement)? == Flow::Exit {
            interpreter.exit_requested = true;
            break;
        }
    }
    if !interpreter.exit_requested {
        for line in input.lines() {
            interpreter.nr += 1;
            interpreter.fnr += 1;
            interpreter.record = line.to_string();
            interpreter.split_record();
            for (index, rule) in program.rules.iter().enumerate() {
                match interpreter.run_rule(rule, index)? {
                    RuleFlow::Continue => {}
                    RuleFlow::Next | RuleFlow::Exit => break,
                }
                if interpreter.exit_requested {
                    break;
                }
            }
            if interpreter.exit_requested {
                break;
            }
        }
    }
    for statement in &program.end {
        if interpreter.execute(statement)? == Flow::Exit {
            break;
        }
    }
    interpreter.finish();
    let _ = out.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn awk(program: &str, input: &str) -> String {
        let mut out = Vec::new();
        execute(program, None, &[], input, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// A `BEGIN`-only program never reads its input, so the float canary's
    /// `awk 'BEGIN{printf …}'` at a terminal answers and exits instead of
    /// waiting for a line (boot-r9-tier1's float-d01 stage).
    #[test]
    fn a_begin_only_program_does_not_read_stdin() {
        struct Unread;
        impl std::io::Read for Unread {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("awk read a stdin a BEGIN-only program must not"))
            }
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["BEGIN{printf \"%.3f\\n\", 1.0/3.0}".to_string()],
            &mut Unread,
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        assert_eq!(String::from_utf8(out).unwrap(), "0.333\n");
    }

    /// The record-reading programs still say so — `END` counts them.
    #[test]
    fn the_record_readers_are_known() {
        assert!(!reads_input("BEGIN { print 1 }").unwrap());
        assert!(reads_input("{ print }").unwrap());
        assert!(reads_input("END { print NR }").unwrap());
        assert!(reads_input("BEGIN { n = 0 } { n++ }").unwrap());
    }

    fn awk_fs(program: &str, separator: char, input: &str) -> String {
        let mut out = Vec::new();
        execute(program, Some(separator), &[], input, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn fields_and_default_action() {        assert_eq!(awk("{ print $1 }", "a b\nc d\n"), "a\nc\n");
        assert_eq!(awk("{ print $0 }", "a b\n"), "a b\n");
        assert_eq!(awk("{ print NF, $2 }", "a b c\n"), "3 b\n");
        assert_eq!(awk("1", "x\ny\n"), "x\ny\n");
        assert_eq!(awk("{ $2 = \"X\"; print }", "a b c\n"), "a X c\n");
    }

    #[test]
    fn begin_end_and_patterns() {
        assert_eq!(
            awk("BEGIN { print \"start\" } { n += 1 } END { print \"n\", n }", "a\nb\n"),
            "start\nn 2\n"
        );
        assert_eq!(awk("$1 > 2 { print $2 }", "1 a\n3 b\n4 c\n"), "b\nc\n");
        assert_eq!(awk("/foo/ { print }", "foo\nbar\nfoobar\n"), "foo\nfoobar\n");
        assert_eq!(awk("$1 ~ /^a/ { print $2 }", "ab one\ncd two\n"), "one\n");
        assert_eq!(awk("$1 !~ /^a/ { print $2 }", "ab one\ncd two\n"), "two\n");
    }

    #[test]
    fn loops_and_arrays() {
        assert_eq!(awk("{ for (i = 1; i <= NF; i++) print i, $i }", "a b\n"), "1 a\n2 b\n");
        assert_eq!(
            awk("{ count[$1]++ } END { for (k in count) print k, count[k] }", "a\nb\na\n"),
            "a 2\nb 1\n"
        );
        assert_eq!(awk("BEGIN { a[\"x\"] = 1; if (\"x\" in a) print \"yes\" }", ""), "yes\n");
        assert_eq!(awk("BEGIN { i = 0; while (i < 2) { print i; i++ } }", ""), "0\n1\n");
        assert_eq!(awk("BEGIN { i = 0; do { print i; i++ } while (i < 2) }", ""), "0\n1\n");
    }

    #[test]
    fn builtins_and_printf() {
        assert_eq!(awk("BEGIN { print length(\"abc\") }", ""), "3\n");
        assert_eq!(awk("BEGIN { print substr(\"abcdef\", 2, 3) }", ""), "bcd\n");
        assert_eq!(awk("BEGIN { print index(\"abcdef\", \"cd\") }", ""), "3\n");
        assert_eq!(
            awk("BEGIN { n = split(\"a:b:c\", parts, \":\"); print n, parts[2] }", ""),
            "3 b\n"
        );
        assert_eq!(
            awk("BEGIN { n = split(\"abc\", parts, \"\"); print n, parts[1], parts[2], parts[3] }", ""),
            "3 a b c\n"
        );
        assert_eq!(awk("{ gsub(/o/, \"0\"); print }", "foo boo\n"), "f00 b00\n");
        assert_eq!(awk("{ sub(/o/, \"0\"); print }", "foo\n"), "f0o\n");
        assert_eq!(awk("BEGIN { printf \"%s=%d\\n\", \"x\", 4 }", ""), "x=4\n");
        assert_eq!(awk("BEGIN { print toupper(\"ab\"), tolower(\"CD\") }", ""), "AB cd\n");
        assert_eq!(awk("BEGIN { print int(3.9), sqrt(9) }", ""), "3 3\n");
    }

    #[test]
    fn separators_and_ranges() {
        assert_eq!(awk_fs("{ print $2 }", ',', "a,b\nc,d\n"), "b\nd\n");
        assert_eq!(awk("$1 == \"b\", $1 == \"d\" { print }", "a\nb\nc\nd\ne\n"), "b\nc\nd\n");
        assert_eq!(awk("{ print $1 }", "a b\n"), "a\n");
        assert_eq!(awk("BEGIN { exit 1 } END { print \"end\" }", "x\n"), "end\n");
    }
}
