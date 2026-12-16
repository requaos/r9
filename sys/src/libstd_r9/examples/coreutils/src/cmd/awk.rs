//! `awk` — the pattern-action language (`awk(1)`), after Harvey's
//! one-true-awk (`sys/src/cmd/awk`).
//!
//! `BEGIN`/`END`, patterns (ranges, `/re/`), user `function`s with array
//! parameters by reference, every `getline` form, `print`/`printf` to
//! files and commands, `close`, `fflush`, `system`, the string builtins
//! (`length`, `substr`, `index`, `split`, `sub`, `gsub`, `match`,
//! `sprintf`, `tolower`, `toupper`, `utf`) and the numeric ones (`int`,
//! `sqrt`, `exp`, `log`, `sin`, `cos`, `atan2`, `rand`, `srand`).  The
//! variables are awk's: `NR`, `NF`, `FNR`, `FS` (a regular expression when
//! longer than one character), `OFS`, `ORS`, `RS` (paragraph mode when
//! empty), `SUBSEP`, `FILENAME`, `RSTART`, `RLENGTH`, `OFMT`, `CONVFMT`,
//! `ENVIRON`, `ARGC` and `ARGV`, which names the inputs as they are read,
//! `var=value` operands included.  Records are read one at a time.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::rc::Rc;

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

/// Names a concatenation does not run into.
const KEYWORDS: &[&str] = &[
    "in", "else", "while", "do", "for", "if", "print", "printf", "next", "nextfile", "exit",
    "return", "delete", "break", "continue", "function", "func", "getline", "BEGIN", "END",
];

fn lex(source: &str) -> Result<Vec<Token>, String> {
    let characters: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut previous = Previous::None;
    let mut depth = 0usize;
    while index < characters.len() {
        let character = characters[index];
        if character == '\\' && characters.get(index + 1) == Some(&'\n') {
            index += 2;
            continue;
        }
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
                    index += 2;
                    match next {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        'r' => text.push('\r'),
                        'b' => text.push('\u{8}'),
                        'f' => text.push('\u{c}'),
                        'v' => text.push('\u{b}'),
                        'a' => text.push('\u{7}'),
                        '\\' => text.push('\\'),
                        '"' => text.push('"'),
                        '/' => text.push('/'),
                        '\n' => {}
                        '0'..='7' => {
                            let mut value = next.to_digit(8).expect("octal");
                            let mut digits = 1;
                            while digits < 3
                                && let Some(digit) =
                                    characters.get(index).and_then(|c| c.to_digit(8))
                            {
                                value = value * 8 + digit;
                                index += 1;
                                digits += 1;
                            }
                            text.push(char::from_u32(value).unwrap_or('\0'));
                        }
                        other => {
                            // An unknown escape keeps its backslash, so a
                            // dynamic regular expression sees `\.`.
                            text.push('\\');
                            text.push(other);
                        }
                    }
                    continue;
                }
                text.push(characters[index]);
                index += 1;
            }
            if index >= characters.len() {
                return Err("non-terminated string".into());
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
            if matches!(characters.get(index), Some('e' | 'E')) {
                let mut at = index + 1;
                if matches!(characters.get(at), Some('+' | '-')) {
                    at += 1;
                }
                if characters.get(at).is_some_and(char::is_ascii_digit) {
                    index = at;
                    while characters.get(index).is_some_and(char::is_ascii_digit) {
                        index += 1;
                    }
                }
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
            let name: String = characters[start..index].iter().collect();
            previous = if KEYWORDS.contains(&name.as_str()) && name != "getline" {
                Previous::Operator
            } else {
                Previous::Value
            };
            tokens.push(Token::Name(name));
            continue;
        }
        if character == '/' && previous != Previous::Value {
            index += 1;
            let mut pattern = String::new();
            while index < characters.len() && characters[index] != '/' {
                if characters[index] == '\\'
                    && let Some(&next) = characters.get(index + 1)
                {
                    if next == '/' {
                        pattern.push('/');
                    } else {
                        pattern.push('\\');
                        pattern.push(next);
                    }
                    index += 2;
                    continue;
                }
                if characters[index] == '\n' {
                    return Err("newline in regular expression".into());
                }
                pattern.push(characters[index]);
                index += 1;
            }
            if index >= characters.len() {
                return Err("non-terminated regular expression".into());
            }
            index += 1;
            tokens.push(Token::Regex(pattern));
            previous = Previous::Value;
            continue;
        }
        let pair: String = characters[index..(index + 2).min(characters.len())].iter().collect();
        if [
            "+=", "-=", "*=", "/=", "%=", "^=", "==", "!=", "<=", ">=", "&&", "||", "++", "--",
            "!~", "**", ">>",
        ]
        .contains(&pair.as_str())
        {
            if pair == "**" {
                tokens.push(Token::Symbol("^".into()));
            } else {
                tokens.push(Token::Symbol(pair.clone()));
            }
            index += 2;
            previous = if pair == "++" || pair == "--" { previous } else { Previous::Operator };
            if pair == "**" && characters.get(index) == Some(&'=') {
                tokens.pop();
                tokens.push(Token::Symbol("^=".into()));
                index += 1;
            }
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
            previous =
                if matches!(character, ')' | ']') { Previous::Value } else { Previous::Operator };
            continue;
        }
        return Err(format!("syntax error at source character {character:?}"));
    }
    tokens.push(Token::End);
    Ok(tokens)
}

#[derive(Clone, Debug)]
enum GetlineFrom {
    /// The main input: `getline`.
    Main,
    /// `getline < file`.
    File(Box<Expr>),
    /// `cmd | getline`.
    Command(Box<Expr>),
}

#[derive(Clone, Debug)]
enum Expr {
    Number(f64),
    Text(String),
    Regex(String),
    Field(Box<Expr>),
    Variable(String),
    Array(String, Box<Expr>),
    /// A parenthesised list: `(i, j) in a`, `print (a, b)`, a subscript.
    Group(Vec<Expr>),
    Assign(Box<Expr>, String, Box<Expr>),
    /// `++x`/`x--`: the target, the step, and whether the new value is
    /// the answer.
    Increment(Box<Expr>, f64, bool),
    Binary(String, Box<Expr>, Box<Expr>),
    Unary(String, Box<Expr>),
    Match(bool, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    In(String, Box<Expr>),
    Getline(GetlineFrom, Option<Box<Expr>>),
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
    NextFile,
    Exit(Option<Expr>),
    Return(Option<Expr>),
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

#[derive(Debug)]
struct Function {
    params: Vec<String>,
    body: Vec<Statement>,
    /// The parameters the body uses as arrays: an unset variable passed
    /// for one becomes the caller's array.
    array_params: HashSet<String>,
}

#[derive(Default)]
struct Program {
    begin: Vec<Statement>,
    end: Vec<Statement>,
    rules: Vec<Rule>,
    functions: HashMap<String, Rc<Function>>,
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

fn is_symbol(token: &Token, expected: &str) -> bool {
    matches!(token, Token::Symbol(symbol) if symbol == expected)
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Parser {
        Parser { tokens, index: 0, limit: usize::MAX }
    }

    fn peek(&self) -> &Token {
        if self.index >= self.limit {
            return &END;
        }
        self.tokens.get(self.index).unwrap_or(&END)
    }

    fn peek_at(&self, offset: usize) -> &Token {
        if self.index + offset >= self.limit {
            return &END;
        }
        self.tokens.get(self.index + offset).unwrap_or(&END)
    }

    fn next(&mut self) -> Token {
        let token = self.peek().clone();
        if self.index < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Token::Newline) || is_symbol(self.peek(), ";") {
            self.index += 1;
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Token::Newline) {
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
                Token::Symbol(symbol) if depth == 0 && symbol == "|" => {
                    if !matches!(self.tokens.get(at + 1), Some(Token::Name(name)) if name == "getline")
                    {
                        return Some(at);
                    }
                }
                Token::Symbol(symbol) if depth == 0 && (symbol == ">" || symbol == ">>") => {
                    return Some(at);
                }
                _ => {}
            }
            at += 1;
        }
        None
    }

    fn accepting(&mut self, expected: &str) -> bool {
        if is_symbol(self.peek(), expected) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn symbol(&mut self, expected: &str) -> Result<(), String> {
        self.skip_newlines();
        if self.accepting(expected) {
            Ok(())
        } else {
            Err(format!("syntax error: expected {expected}, saw {:?}", self.peek()))
        }
    }

    fn name(&mut self) -> Result<String, String> {
        match self.next() {
            Token::Name(name) => Ok(name),
            other => Err(format!("syntax error: expected a name, saw {other:?}")),
        }
    }

    fn program(&mut self) -> Result<Program, String> {
        let mut program = Program::default();
        self.skip_separators();
        while !matches!(self.peek(), Token::End) {
            if let Token::Name(keyword) = self.peek().clone() {
                if keyword == "BEGIN" || keyword == "END" {
                    self.next();
                    self.skip_newlines();
                    self.symbol("{")?;
                    let body = self.block_body()?;
                    if keyword == "BEGIN" { &mut program.begin } else { &mut program.end }
                        .extend(body);
                    self.skip_separators();
                    continue;
                }
                if keyword == "function" || keyword == "func" {
                    self.next();
                    let name = self.name()?;
                    self.symbol("(")?;
                    let mut params = Vec::new();
                    self.skip_newlines();
                    if !self.accepting(")") {
                        loop {
                            self.skip_newlines();
                            params.push(self.name()?);
                            self.skip_newlines();
                            if self.accepting(")") {
                                break;
                            }
                            self.symbol(",")?;
                        }
                    }
                    self.skip_newlines();
                    self.symbol("{")?;
                    let body = self.block_body()?;
                    let array_params = params
                        .iter()
                        .filter(|param| body.iter().any(|statement| statement.uses_array(param)))
                        .cloned()
                        .collect();
                    program
                        .functions
                        .insert(name, Rc::new(Function { params, body, array_params }));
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
                self.skip_newlines();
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
                return Err("syntax error: missing }".into());
            }
            statements.push(self.statement()?);
        }
        Ok(statements)
    }

    fn at_statement_end(&self) -> bool {
        matches!(self.peek(), Token::Newline | Token::End)
            || is_symbol(self.peek(), ";")
            || is_symbol(self.peek(), "}")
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
                    let saved = self.index;
                    self.skip_separators();
                    let otherwise = if matches!(self.peek(), Token::Name(word) if word == "else") {
                        self.next();
                        self.skip_separators();
                        Some(Box::new(self.statement()?))
                    } else {
                        self.index = saved;
                        None
                    };
                    return Ok(Statement::If(condition, then, otherwise));
                }
                "while" => {
                    self.next();
                    self.symbol("(")?;
                    let condition = self.expression()?;
                    self.symbol(")")?;
                    if is_symbol(self.peek(), ";") {
                        return Ok(Statement::While(condition, Box::new(Statement::Block(vec![]))));
                    }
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
                        return Err("syntax error: expected while".into());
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
                        && matches!(self.peek_at(1), Token::Name(word) if word == "in")
                        && matches!(self.peek_at(3), Token::Symbol(symbol) if symbol == ")")
                    {
                        self.next();
                        self.next();
                        let array = self.name()?;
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
                    self.skip_newlines();
                    let condition = if self.accepting(";") {
                        None
                    } else {
                        let expression = self.expression()?;
                        self.symbol(";")?;
                        Some(expression)
                    };
                    self.skip_newlines();
                    let increment = if self.accepting(")") {
                        None
                    } else {
                        let expression = self.expression()?;
                        self.symbol(")")?;
                        Some(expression)
                    };
                    if is_symbol(self.peek(), ";") {
                        return Ok(Statement::For(
                            initial,
                            condition,
                            increment,
                            Box::new(Statement::Block(vec![])),
                        ));
                    }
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
                    while !self.at_statement_end() {
                        items.push(self.expression()?);
                        if !self.accepting(",") {
                            break;
                        }
                        self.skip_newlines();
                    }
                    self.limit = saved;
                    if let [Expr::Group(group)] = items.as_slice() {
                        items = group.clone();
                    }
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
                            Some((kind, Box::new(self.concatenation()?)))
                        }
                        None => None,
                    };
                    return Ok(Statement::Print(items, printf, redirect));
                }
                "next" => {
                    self.next();
                    return Ok(Statement::Next);
                }
                "nextfile" => {
                    self.next();
                    return Ok(Statement::NextFile);
                }
                "exit" | "return" => {
                    self.next();
                    let value =
                        if self.at_statement_end() { None } else { Some(self.expression()?) };
                    return Ok(if keyword == "exit" {
                        Statement::Exit(value)
                    } else {
                        Statement::Return(value)
                    });
                }
                "delete" => {
                    self.next();
                    let name = self.name()?;
                    let key = if self.accepting("[") { Some(self.subscript()?) } else { None };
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

    /// A subscript after its `[`: one expression, or a list joined by
    /// `SUBSEP`.
    fn subscript(&mut self) -> Result<Expr, String> {
        let mut keys = vec![self.expression()?];
        while self.accepting(",") {
            self.skip_newlines();
            keys.push(self.expression()?);
        }
        self.symbol("]")?;
        Ok(if keys.len() == 1 { keys.pop().expect("one") } else { Expr::Group(keys) })
    }

    fn expression(&mut self) -> Result<Expr, String> {
        self.ternary()
    }

    fn ternary(&mut self) -> Result<Expr, String> {
        let condition = self.or()?;
        if self.accepting("?") {
            self.skip_newlines();
            let then = self.ternary()?;
            self.skip_newlines();
            self.symbol(":")?;
            self.skip_newlines();
            let otherwise = self.ternary()?;
            return Ok(Expr::Ternary(Box::new(condition), Box::new(then), Box::new(otherwise)));
        }
        if let Token::Symbol(operator) = self.peek().clone()
            && ["=", "+=", "-=", "*=", "/=", "%=", "^="].contains(&operator.as_str())
            && is_lvalue(&condition)
        {
            self.next();
            self.skip_newlines();
            let value = self.ternary()?;
            return Ok(Expr::Assign(Box::new(condition), operator, Box::new(value)));
        }
        Ok(condition)
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut left = self.and()?;
        while self.accepting("||") {
            self.skip_newlines();
            let right = self.and()?;
            left = Expr::Binary("||".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut left = self.membership()?;
        while self.accepting("&&") {
            self.skip_newlines();
            let right = self.membership()?;
            left = Expr::Binary("&&".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn membership(&mut self) -> Result<Expr, String> {
        let mut left = self.match_expression()?;
        while matches!(self.peek(), Token::Name(word) if word == "in") {
            self.next();
            let array = self.name()?;
            left = Expr::In(array, Box::new(left));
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
        let left = self.piped_getline()?;
        if let Token::Symbol(operator) = self.peek()
            && ["==", "!=", "<", "<=", ">", ">="].contains(&operator.as_str())
        {
            let operator = operator.clone();
            self.next();
            let right = self.piped_getline()?;
            return Ok(Expr::Binary(operator, Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    /// `cmd | getline [var]`, which binds looser than concatenation.
    fn piped_getline(&mut self) -> Result<Expr, String> {
        let mut left = self.concatenation()?;
        while is_symbol(self.peek(), "|")
            && matches!(self.peek_at(1), Token::Name(name) if name == "getline")
        {
            self.next();
            self.next();
            let target = self.getline_target()?;
            left = Expr::Getline(GetlineFrom::Command(Box::new(left)), target);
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
        match self.peek() {
            Token::Number(_) | Token::Text(_) | Token::Regex(_) => true,
            Token::Name(name) => !KEYWORDS.contains(&name.as_str()),
            Token::Symbol(symbol) => ["$", "(", "!", "-"].contains(&symbol.as_str()),
            _ => false,
        }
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
        self.power()
    }

    fn power(&mut self) -> Result<Expr, String> {
        let left = self.prefix()?;
        if self.accepting("^") {
            let right = self.unary()?;
            return Ok(Expr::Binary("^".into(), Box::new(left), Box::new(right)));
        }
        Ok(left)
    }

    fn prefix(&mut self) -> Result<Expr, String> {
        if let Token::Symbol(operator) = self.peek()
            && (operator == "++" || operator == "--")
        {
            let delta = if operator == "++" { 1.0 } else { -1.0 };
            self.next();
            let target = self.prefix()?;
            if !is_lvalue(&target) {
                return Err("syntax error: ++ or -- needs a variable".into());
            }
            return Ok(Expr::Increment(Box::new(target), delta, true));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let value = self.primary()?;
        if is_lvalue(&value)
            && let Token::Symbol(operator) = self.peek()
            && (operator == "++" || operator == "--")
        {
            let delta = if operator == "++" { 1.0 } else { -1.0 };
            self.next();
            return Ok(Expr::Increment(Box::new(value), delta, false));
        }
        Ok(value)
    }

    /// The variable a `getline` sets, if one follows it.
    fn getline_target(&mut self) -> Result<Option<Box<Expr>>, String> {
        match self.peek().clone() {
            Token::Name(name) if !KEYWORDS.contains(&name.as_str()) => {
                self.next();
                if self.accepting("[") {
                    let key = self.subscript()?;
                    return Ok(Some(Box::new(Expr::Array(name, Box::new(key)))));
                }
                Ok(Some(Box::new(Expr::Variable(name))))
            }
            Token::Symbol(symbol) if symbol == "$" => {
                self.next();
                let index = self.prefix()?;
                Ok(Some(Box::new(Expr::Field(Box::new(index)))))
            }
            _ => Ok(None),
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        self.skip_newlines();
        match self.next() {
            Token::Number(number) => Ok(Expr::Number(number)),
            Token::Text(text) => Ok(Expr::Text(text)),
            Token::Regex(pattern) => Ok(Expr::Regex(pattern)),
            Token::Symbol(symbol) if symbol == "(" => {
                let saved = self.limit;
                self.limit = usize::MAX;
                let mut items = vec![self.expression()?];
                while self.accepting(",") {
                    self.skip_newlines();
                    items.push(self.expression()?);
                }
                self.symbol(")")?;
                self.limit = saved;
                Ok(if items.len() == 1 { items.pop().expect("one") } else { Expr::Group(items) })
            }
            Token::Symbol(symbol) if symbol == "$" => {
                let value = self.prefix()?;
                Ok(Expr::Field(Box::new(value)))
            }
            Token::Name(name) if name == "getline" => {
                let target = self.getline_target()?;
                if self.accepting("<") {
                    let file = self.prefix()?;
                    return Ok(Expr::Getline(GetlineFrom::File(Box::new(file)), target));
                }
                Ok(Expr::Getline(GetlineFrom::Main, target))
            }
            Token::Name(name) if KEYWORDS.contains(&name.as_str()) => {
                Err(format!("syntax error at {name}"))
            }
            Token::Name(name) => {
                if self.accepting("[") {
                    let key = self.subscript()?;
                    return Ok(Expr::Array(name, Box::new(key)));
                }
                if self.accepting("(") {
                    let mut arguments = Vec::new();
                    let saved = self.limit;
                    self.limit = usize::MAX;
                    self.skip_newlines();
                    if !self.accepting(")") {
                        loop {
                            self.skip_newlines();
                            arguments.push(self.expression()?);
                            self.skip_newlines();
                            if self.accepting(")") {
                                break;
                            }
                            self.symbol(",")?;
                        }
                    }
                    self.limit = saved;
                    return Ok(Expr::Call(name, arguments));
                }
                if name == "length" {
                    return Ok(Expr::Call(name, Vec::new()));
                }
                Ok(Expr::Variable(name))
            }
            other => Err(format!("syntax error at {other:?}")),
        }
    }
}

fn is_lvalue(expression: &Expr) -> bool {
    matches!(expression, Expr::Variable(_) | Expr::Array(..) | Expr::Field(_))
}

impl Statement {
    /// Whether this statement uses `name` as an array.
    fn uses_array(&self, name: &str) -> bool {
        let either = |expression: &Option<Expr>| {
            expression.as_ref().is_some_and(|expression| expression.uses_array(name))
        };
        match self {
            Statement::Expression(expression) => expression.uses_array(name),
            Statement::Print(items, _, redirect) => {
                items.iter().any(|item| item.uses_array(name))
                    || redirect.as_ref().is_some_and(|(_, target)| target.uses_array(name))
            }
            Statement::If(condition, then, otherwise) => {
                condition.uses_array(name)
                    || then.uses_array(name)
                    || otherwise.as_ref().is_some_and(|otherwise| otherwise.uses_array(name))
            }
            Statement::While(condition, body) | Statement::DoWhile(body, condition) => {
                condition.uses_array(name) || body.uses_array(name)
            }
            Statement::For(initial, condition, increment, body) => {
                either(initial) || either(condition) || either(increment) || body.uses_array(name)
            }
            Statement::ForIn(_, array, body) => array == name || body.uses_array(name),
            Statement::Block(statements) => statements.iter().any(|s| s.uses_array(name)),
            Statement::Exit(value) | Statement::Return(value) => either(value),
            Statement::Delete(array, key) => array == name || either(key),
            Statement::Next | Statement::NextFile | Statement::Break | Statement::Continue => false,
        }
    }
}

impl Expr {
    fn uses_array(&self, name: &str) -> bool {
        match self {
            Expr::Number(_) | Expr::Text(_) | Expr::Regex(_) | Expr::Variable(_) => false,
            Expr::Array(array, key) => array == name || key.uses_array(name),
            Expr::In(array, key) => array == name || key.uses_array(name),
            Expr::Field(inner) | Expr::Unary(_, inner) | Expr::Increment(inner, ..) => {
                inner.uses_array(name)
            }
            Expr::Group(items) => items.iter().any(|item| item.uses_array(name)),
            Expr::Assign(target, _, value) => target.uses_array(name) || value.uses_array(name),
            Expr::Binary(_, left, right) | Expr::Match(_, left, right) => {
                left.uses_array(name) || right.uses_array(name)
            }
            Expr::Ternary(a, b, c) => {
                a.uses_array(name) || b.uses_array(name) || c.uses_array(name)
            }
            Expr::Call(function, arguments) => {
                (function == "split"
                    && matches!(arguments.get(1), Some(Expr::Variable(array)) if array == name))
                    || arguments.iter().any(|argument| argument.uses_array(name))
            }
            Expr::Getline(from, target) => {
                let from = match from {
                    GetlineFrom::Main => false,
                    GetlineFrom::File(inner) | GetlineFrom::Command(inner) => {
                        inner.uses_array(name)
                    }
                };
                from || target.as_ref().is_some_and(|target| target.uses_array(name))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    /// A variable never set: the empty string and zero at once.
    Uninit,
    Number(f64),
    Text(String),
    /// Input text — a field, a `getline` variable, an `ARGV` or `ENVIRON`
    /// element — that compares as a number when it looks like one.
    StrNum(String),
    /// An array, by its slot in [`Interpreter::arrays`].
    Array(usize),
}

impl Value {
    fn truthy(&self) -> bool {
        match self {
            Value::Uninit | Value::Array(_) => false,
            Value::Number(number) => *number != 0.0,
            Value::Text(text) => !text.is_empty(),
            Value::StrNum(text) => match looks_numeric(text) {
                Some(number) => number != 0.0,
                None => !text.is_empty(),
            },
        }
    }

    fn number(&self) -> f64 {
        match self {
            Value::Uninit | Value::Array(_) => 0.0,
            Value::Number(number) => *number,
            Value::Text(text) | Value::StrNum(text) => atof(text),
        }
    }

    fn text(&self) -> String {
        self.text_in("%.6g")
    }

    /// The string of the value, a non-integral number through `format`
    /// (`CONVFMT`, or `OFMT` for output).
    fn text_in(&self, format: &str) -> String {
        match self {
            Value::Number(number) => number_text(*number, format),
            Value::Text(text) | Value::StrNum(text) => text.clone(),
            Value::Uninit | Value::Array(_) => String::new(),
        }
    }

    /// Whether a comparison takes this value as a number.
    fn numeric(&self) -> bool {
        match self {
            Value::Uninit | Value::Number(_) => true,
            Value::StrNum(text) => looks_numeric(text).is_some(),
            Value::Text(_) | Value::Array(_) => false,
        }
    }
}

fn number_text(number: f64, format: &str) -> String {
    if number.fract() == 0.0 && number.abs() < 1e18 {
        format!("{}", number as i64)
    } else {
        format_values(format, &[Value::Number(number)])
    }
}

/// The whole of `text` as a number, as awk's `is_number` reads it.
fn looks_numeric(text: &str) -> Option<f64> {
    let trimmed = text.trim_matches([' ', '\t', '\n']);
    if trimmed.is_empty() || trimmed.chars().any(|c| !(c.is_ascii_digit() || "+-.eE".contains(c))) {
        return None;
    }
    trimmed.parse().ok()
}

/// The leading number of `text`, as `atof` reads it: `"3abc"` is 3.
fn atof(text: &str) -> f64 {
    let text = text.trim_start_matches([' ', '\t', '\n']);
    let bytes = text.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        end = 1;
    }
    let digits_start = end;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    if end == digits_start || (end == digits_start + 1 && bytes[digits_start] == b'.') {
        return 0.0;
    }
    if end < bytes.len() && (bytes[end] == b'e' || bytes[end] == b'E') {
        let mut at = end + 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        if bytes.get(at).is_some_and(u8::is_ascii_digit) {
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            end = at;
        }
    }
    text[..end].parse().unwrap_or(0.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flow {
    Normal,
    Next,
    NextFile,
    Break,
    Continue,
    Exit,
    Return,
}

/// A redirection's other end, kept open until `close` or the end.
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

    fn flush(&mut self) {
        match self {
            Sink::File(file) => {
                let _ = file.flush();
            }
            Sink::Pipe(child) => {
                if let Some(stdin) = child.stdin.as_mut() {
                    let _ = stdin.flush();
                }
            }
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

/// A `getline` source other than the main input.
enum Source {
    File(BufReader<std::fs::File>),
    Command(std::process::Child, BufReader<std::process::ChildStdout>),
}

impl Source {
    fn reader(&mut self) -> &mut dyn BufRead {
        match self {
            Source::File(file) => file,
            Source::Command(_, stdout) => stdout,
        }
    }

    fn close(self) {
        if let Source::Command(mut child, stdout) = self {
            drop(stdout);
            let _ = child.wait();
        }
    }
}

enum Main {
    Stdin,
    File(BufReader<std::fs::File>),
}

/// The command `system`, `print |` and `| getline` run: rc on r9, as
/// Harvey's awk runs `rc -c`; the host's shell on the host.
fn shell(command: &str) -> std::process::Command {
    let mut shell = std::process::Command::new(if cfg!(target_os = "r9") { "rc" } else { "sh" });
    shell.arg("-c").arg(command);
    shell
}

/// One record of `source` under `rs`: a line, a record ending in the
/// first character of `rs`, or with `rs` empty a paragraph.
fn read_record(source: &mut dyn BufRead, rs: &str) -> std::io::Result<Option<String>> {
    let mut buffer = Vec::new();
    if rs.is_empty() {
        loop {
            let available = source.fill_buf()?;
            if available.first() == Some(&b'\n') {
                source.consume(1);
            } else {
                break;
            }
        }
        let mut line = Vec::new();
        loop {
            line.clear();
            if source.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            if line == b"\n" {
                break;
            }
            if !buffer.is_empty() {
                buffer.push(b'\n');
            }
            let end = line.len() - usize::from(line.last() == Some(&b'\n'));
            buffer.extend_from_slice(&line[..end]);
        }
        if buffer.is_empty() {
            return Ok(None);
        }
        return Ok(Some(String::from_utf8_lossy(&buffer).into_owned()));
    }
    let separator = rs.as_bytes()[0];
    if source.read_until(separator, &mut buffer)? == 0 {
        return Ok(None);
    }
    if buffer.last() == Some(&separator) {
        buffer.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buffer).into_owned()))
}

struct Interpreter<'a> {
    globals: HashMap<String, Value>,
    /// The locals of each active user function, innermost last.
    frames: Vec<HashMap<String, Value>>,
    arrays: Vec<BTreeMap<String, Value>>,
    functions: HashMap<String, Rc<Function>>,
    record: String,
    /// `$1` onward.
    fields: Vec<String>,
    ranges: Vec<bool>,
    sinks: HashMap<String, Sink>,
    sources: HashMap<String, Source>,
    out: &'a mut dyn Write,
    stdin: &'a mut dyn BufRead,
    main: Option<Main>,
    /// The next `ARGV` index the main input reads.
    argv_next: usize,
    /// Whether a file operand was met (else the main input is stdin).
    had_file: bool,
    main_done: bool,
    exit_status: i32,
    return_value: Value,
    /// A `next`/`exit` raised inside a function, on its way out.
    pending: Option<Flow>,
    depth: usize,
    seed: f64,
    random: u64,
    safe: bool,
}

const MAX_DEPTH: usize = 200;

impl<'a> Interpreter<'a> {
    fn new(
        program: &Program,
        out: &'a mut dyn Write,
        stdin: &'a mut dyn BufRead,
        argv: &[String],
    ) -> Interpreter<'a> {
        let mut interpreter = Interpreter {
            globals: HashMap::new(),
            frames: Vec::new(),
            arrays: Vec::new(),
            functions: program.functions.clone(),
            record: String::new(),
            fields: Vec::new(),
            ranges: vec![false; program.rules.len()],
            sinks: HashMap::new(),
            sources: HashMap::new(),
            out,
            stdin,
            main: None,
            argv_next: 1,
            had_file: false,
            main_done: false,
            exit_status: 0,
            return_value: Value::Uninit,
            pending: None,
            depth: 0,
            seed: 1.0,
            random: 1,
            safe: false,
        };
        for (name, value) in [
            ("FS", " "),
            ("OFS", " "),
            ("ORS", "\n"),
            ("RS", "\n"),
            ("SUBSEP", "\u{1c}"),
            ("CONVFMT", "%.6g"),
            ("OFMT", "%.6g"),
            ("FILENAME", ""),
        ] {
            interpreter.globals.insert(name.into(), Value::Text(value.into()));
        }
        for name in ["NR", "FNR", "RSTART"] {
            interpreter.globals.insert(name.into(), Value::Number(0.0));
        }
        interpreter.globals.insert("RLENGTH".into(), Value::Number(-1.0));
        interpreter.globals.insert("ARGC".into(), Value::Number(argv.len() as f64));
        let id = interpreter.array_id("ARGV");
        for (index, argument) in argv.iter().enumerate() {
            interpreter.arrays[id].insert(index.to_string(), Value::StrNum(argument.clone()));
        }
        let id = interpreter.array_id("ENVIRON");
        for (name, value) in std::env::vars_os() {
            interpreter.arrays[id].insert(
                name.to_string_lossy().into_owned(),
                Value::StrNum(value.to_string_lossy().into_owned()),
            );
        }
        interpreter
    }

    fn get(&self, name: &str) -> Value {
        if let Some(value) = self.frames.last().and_then(|frame| frame.get(name)) {
            return value.clone();
        }
        if name == "NF" {
            return Value::Number(self.fields.len() as f64);
        }
        self.globals.get(name).cloned().unwrap_or(Value::Uninit)
    }

    fn set(&mut self, name: &str, value: Value) {
        if let Some(slot) = self.frames.last_mut().and_then(|frame| frame.get_mut(name)) {
            *slot = value;
            return;
        }
        if name == "NF" {
            let count = value.number().max(0.0) as usize;
            self.fields.resize(count, String::new());
            self.rebuild_record();
            return;
        }
        self.globals.insert(name.to_string(), value);
    }

    fn text_of(&self, name: &str) -> String {
        self.get(name).text()
    }

    /// The array `name` names, made on first use.
    fn array_id(&mut self, name: &str) -> usize {
        if let Value::Array(id) = self.get(name) {
            return id;
        }
        let id = self.arrays.len();
        self.arrays.push(BTreeMap::new());
        self.set(name, Value::Array(id));
        id
    }

    fn element(&mut self, name: &str, key: &str) -> Value {
        let id = self.array_id(name);
        self.arrays[id].get(key).cloned().unwrap_or(Value::Uninit)
    }

    fn set_element(&mut self, name: &str, key: String, value: Value) {
        let id = self.array_id(name);
        self.arrays[id].insert(key, value);
    }

    fn field(&self, index: usize) -> Value {
        if index == 0 {
            return Value::StrNum(self.record.clone());
        }
        self.fields.get(index - 1).cloned().map(Value::StrNum).unwrap_or(Value::Uninit)
    }

    fn set_field(&mut self, index: usize, value: &Value) {
        if index == 0 {
            self.set_record(value.text());
            return;
        }
        if self.fields.len() < index {
            self.fields.resize(index, String::new());
        }
        self.fields[index - 1] = value.text();
        self.rebuild_record();
    }

    fn rebuild_record(&mut self) {
        let separator = self.text_of("OFS");
        self.record = self.fields.join(&separator);
    }

    fn set_record(&mut self, record: String) {
        self.record = record;
        let fs = self.text_of("FS");
        let paragraph = self.text_of("RS").is_empty();
        self.fields = split_fields(&self.record, &fs, paragraph);
    }

    fn bump(&mut self, name: &str) {
        let value = self.get(name).number() + 1.0;
        self.set(name, Value::Number(value));
    }

    /// The key a subscript evaluates to, a list joined by `SUBSEP`.
    fn key(&mut self, expression: &Expr) -> Result<String, String> {
        if let Expr::Group(items) = expression {
            let separator = self.text_of("SUBSEP");
            let mut keys = Vec::new();
            for item in items {
                keys.push(self.evaluate(item)?.text());
            }
            return Ok(keys.join(&separator));
        }
        Ok(self.evaluate(expression)?.text())
    }

    fn assign(&mut self, target: &Expr, value: Value) -> Result<(), String> {
        match target {
            Expr::Variable(name) => self.set(name, value),
            Expr::Array(name, key) => {
                let key = self.key(key)?;
                self.set_element(name, key, value);
            }
            Expr::Field(index) => {
                let index = self.evaluate(index)?.number().max(0.0) as usize;
                self.set_field(index, &value);
            }
            _ => return Err("assignment to a non-variable".into()),
        }
        Ok(())
    }

    /// The regular expression an argument names: `/re/` itself, or its
    /// value as a string.
    fn pattern(&mut self, expression: &Expr) -> Result<String, String> {
        match expression {
            Expr::Regex(pattern) => Ok(pattern.clone()),
            other => Ok(self.evaluate(other)?.text()),
        }
    }

    /// The next record of the main input, across the `ARGV` operands;
    /// `var=value` operands are assigned as they are reached.
    fn next_main_record(&mut self) -> Result<Option<String>, String> {
        let _ = self.out.flush();
        loop {
            if self.main_done {
                return Ok(None);
            }
            if self.main.is_none() && !self.open_next_main()? {
                self.main_done = true;
                return Ok(None);
            }
            let rs = self.text_of("RS");
            let Interpreter { stdin, main, .. } = self;
            let reader: &mut dyn BufRead = match main.as_mut().expect("opened") {
                Main::Stdin => &mut **stdin,
                Main::File(file) => file,
            };
            match read_record(reader, &rs) {
                Ok(Some(record)) => {
                    self.bump("NR");
                    self.bump("FNR");
                    return Ok(Some(record));
                }
                Ok(None) => self.main = None,
                Err(error) => {
                    let name = self.text_of("FILENAME");
                    return Err(format!("read error on {name}: {error}"));
                }
            }
        }
    }

    fn open_next_main(&mut self) -> Result<bool, String> {
        let argc = self.get("ARGC").number().max(0.0) as usize;
        while self.argv_next < argc {
            let index = self.argv_next;
            self.argv_next += 1;
            let argument = self.element("ARGV", &index.to_string()).text();
            if argument.is_empty() {
                continue;
            }
            if let Some((name, value)) = command_line_assignment(&argument) {
                self.set(&name, Value::StrNum(value));
                continue;
            }
            self.had_file = true;
            self.set("FNR", Value::Number(0.0));
            self.set("FILENAME", Value::Text(argument.clone()));
            if argument == "-" || argument == "/dev/stdin" {
                self.main = Some(Main::Stdin);
                return Ok(true);
            }
            return match std::fs::File::open(&argument) {
                Ok(file) => {
                    self.main = Some(Main::File(BufReader::new(file)));
                    Ok(true)
                }
                Err(_) => Err(format!("can't open file {argument}")),
            };
        }
        if !self.had_file {
            self.had_file = true;
            self.set("FNR", Value::Number(0.0));
            self.main = Some(Main::Stdin);
            return Ok(true);
        }
        Ok(false)
    }

    fn getline(&mut self, from: &GetlineFrom, target: Option<&Expr>) -> Result<Value, String> {
        let record = match from {
            GetlineFrom::Main => match self.next_main_record() {
                Ok(record) => record,
                Err(_) => return Ok(Value::Number(-1.0)),
            },
            GetlineFrom::File(name) => {
                let name = self.evaluate(name)?.text();
                if name == "-" || name == "/dev/stdin" {
                    let _ = self.out.flush();
                    let rs = self.text_of("RS");
                    match read_record(&mut *self.stdin, &rs) {
                        Ok(record) => record,
                        Err(_) => return Ok(Value::Number(-1.0)),
                    }
                } else {
                    if !self.sources.contains_key(&name) {
                        match std::fs::File::open(&name) {
                            Ok(file) => {
                                self.sources
                                    .insert(name.clone(), Source::File(BufReader::new(file)));
                            }
                            Err(_) => return Ok(Value::Number(-1.0)),
                        }
                    }
                    self.read_source(&name)?
                }
            }
            GetlineFrom::Command(command) => {
                let command = self.evaluate(command)?.text();
                if self.safe {
                    return Err("cmd | getline is unsafe".into());
                }
                if !self.sources.contains_key(&command) {
                    let _ = self.out.flush();
                    let spawned = shell(&command).stdout(std::process::Stdio::piped()).spawn();
                    match spawned {
                        Ok(mut child) => {
                            let stdout = child.stdout.take().expect("piped");
                            self.sources.insert(
                                command.clone(),
                                Source::Command(child, BufReader::new(stdout)),
                            );
                        }
                        Err(_) => return Ok(Value::Number(-1.0)),
                    }
                }
                self.read_source(&command)?
            }
        };
        let Some(record) = record else {
            return Ok(Value::Number(0.0));
        };
        match target {
            Some(target) => self.assign(target, Value::StrNum(record))?,
            None => self.set_record(record),
        }
        Ok(Value::Number(1.0))
    }

    fn read_source(&mut self, name: &str) -> Result<Option<String>, String> {
        let rs = self.text_of("RS");
        let source = self.sources.get_mut(name).expect("opened");
        read_record(source.reader(), &rs).map_err(|error| format!("read error on {name}: {error}"))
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
                let index = self.evaluate(index)?.number();
                if index < 0.0 {
                    return Err(format!("trying to access out of range field {}", index as i64));
                }
                Ok(self.field(index as usize))
            }
            Expr::Variable(name) => Ok(self.get(name)),
            Expr::Array(name, key) => {
                let key = self.key(key)?;
                Ok(self.element(name, &key))
            }
            Expr::Group(items) => {
                let separator = self.text_of("SUBSEP");
                let mut texts = Vec::new();
                for item in items {
                    texts.push(self.evaluate(item)?.text());
                }
                Ok(Value::Text(texts.join(&separator)))
            }
            Expr::Assign(target, operator, value) => {
                let value = self.evaluate(value)?;
                let result = if operator == "=" {
                    match value {
                        Value::Array(_) => return Err("can't assign an array".into()),
                        value => value,
                    }
                } else {
                    let current = self.evaluate(target)?.number();
                    Value::Number(arithmetic(
                        operator.trim_end_matches('='),
                        current,
                        value.number(),
                    )?)
                };
                self.assign(target, result.clone())?;
                Ok(result)
            }
            Expr::Increment(target, delta, prefix) => {
                let current = self.evaluate(target)?.number();
                let updated = current + delta;
                self.assign(target, Value::Number(updated))?;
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
                if operator == "&&" || operator == "||" {
                    let left = self.evaluate(left)?.truthy();
                    if left == (operator == "||") {
                        return Ok(Value::Number(f64::from(left)));
                    }
                    let right = self.evaluate(right)?;
                    return Ok(Value::Number(f64::from(right.truthy())));
                }
                let left = self.evaluate(left)?;
                let right = self.evaluate(right)?;
                if operator == "concat" {
                    let format = self.text_of("CONVFMT");
                    return Ok(Value::Text(format!(
                        "{}{}",
                        left.text_in(&format),
                        right.text_in(&format)
                    )));
                }
                if ["==", "!=", "<", "<=", ">", ">="].contains(&operator.as_str()) {
                    let ordering = compare(&left, &right);
                    let result = match operator.as_str() {
                        "==" => ordering.is_eq(),
                        "!=" => ordering.is_ne(),
                        "<" => ordering.is_lt(),
                        "<=" => ordering.is_le(),
                        ">" => ordering.is_gt(),
                        _ => ordering.is_ge(),
                    };
                    return Ok(Value::Number(f64::from(result)));
                }
                Ok(Value::Number(arithmetic(operator, left.number(), right.number())?))
            }
            Expr::Match(negated, left, right) => {
                let left = self.evaluate(left)?.text();
                let pattern = self.pattern(right)?;
                let regex = Regex::new(&pattern)?;
                Ok(Value::Number(f64::from(regex.is_match(&left) != *negated)))
            }
            Expr::Ternary(condition, then, otherwise) => {
                if self.evaluate(condition)?.truthy() {
                    self.evaluate(then)
                } else {
                    self.evaluate(otherwise)
                }
            }
            Expr::In(array, key) => {
                let key = self.key(key)?;
                let id = self.array_id(array);
                Ok(Value::Number(f64::from(self.arrays[id].contains_key(&key))))
            }
            Expr::Call(name, arguments) => self.call(name, arguments),
            Expr::Getline(from, target) => self.getline(from, target.as_deref()),
        }
    }

    fn argument(&mut self, arguments: &[Expr], index: usize, name: &str) -> Result<Value, String> {
        match arguments.get(index) {
            Some(argument) => self.evaluate(argument),
            None => Err(format!("{name}: missing argument")),
        }
    }

    fn call(&mut self, name: &str, arguments: &[Expr]) -> Result<Value, String> {
        if let Some(function) = self.functions.get(name).cloned() {
            return self.call_user(name, &function, arguments);
        }
        let number = |interpreter: &mut Self, index: usize| -> Result<f64, String> {
            Ok(interpreter.argument(arguments, index, name)?.number())
        };
        let text = |interpreter: &mut Self, index: usize| -> Result<String, String> {
            Ok(interpreter.argument(arguments, index, name)?.text())
        };
        let value = match name {
            "length" => match arguments.first() {
                None => Value::Number(self.record.chars().count() as f64),
                Some(Expr::Variable(variable)) if matches!(self.get(variable), Value::Array(_)) => {
                    let id = self.array_id(variable);
                    Value::Number(self.arrays[id].len() as f64)
                }
                Some(argument) => {
                    Value::Number(self.evaluate(argument)?.text().chars().count() as f64)
                }
            },
            "substr" => {
                let characters: Vec<char> = text(self, 0)?.chars().collect();
                let total = characters.len() as f64;
                // run.c's substr: m truncates, below 1 is 1, and n is cut to fit.
                let mut start = number(self, 1)?.trunc();
                if start <= 0.0 {
                    start = 1.0;
                } else if start > total {
                    start = total + 1.0;
                }
                let mut length = match arguments.get(2) {
                    Some(_) => number(self, 2)?.trunc().max(0.0),
                    None => total,
                };
                if length > total + 1.0 - start {
                    length = total + 1.0 - start;
                }
                let start = start as usize - 1;
                Value::Text(characters[start..start + length as usize].iter().collect())
            }
            "index" => {
                let haystack = text(self, 0)?;
                let needle = text(self, 1)?;
                let position = haystack
                    .find(&needle)
                    .map(|byte| haystack[..byte].chars().count() as f64 + 1.0);
                Value::Number(position.unwrap_or(0.0))
            }
            "split" => {
                let source = text(self, 0)?;
                let array = match arguments.get(1) {
                    Some(Expr::Variable(array)) => array.clone(),
                    _ => return Err("split: the second argument must be an array".into()),
                };
                let separator = match arguments.get(2) {
                    Some(argument) => self.pattern(argument)?,
                    None => self.text_of("FS"),
                };
                let pieces = split_fields(&source, &separator, false);
                let id = self.array_id(&array);
                self.arrays[id].clear();
                for (index, piece) in pieces.iter().enumerate() {
                    self.arrays[id].insert((index + 1).to_string(), Value::StrNum(piece.clone()));
                }
                Value::Number(pieces.len() as f64)
            }
            "sub" | "gsub" => {
                let pattern = match arguments.first() {
                    Some(argument) => self.pattern(argument)?,
                    None => return Err(format!("{name}: missing argument")),
                };
                let replacement = text(self, 1)?;
                let regex = Regex::new(&pattern)?;
                let target =
                    arguments.get(2).cloned().unwrap_or(Expr::Field(Box::new(Expr::Number(0.0))));
                if !is_lvalue(&target) {
                    return Err(format!("{name}: the target must be a variable"));
                }
                let current = self.evaluate(&target)?.text();
                let (replaced, count) = if name == "gsub" {
                    crate::regex::replace_all(&regex, &current, &replacement)
                } else {
                    let (replaced, found) =
                        crate::regex::replace_first(&regex, &current, &replacement);
                    (replaced, usize::from(found))
                };
                if count > 0 {
                    self.assign(&target, Value::Text(replaced))?;
                }
                Value::Number(count as f64)
            }
            "match" => {
                let haystack = text(self, 0)?;
                let pattern = match arguments.get(1) {
                    Some(argument) => self.pattern(argument)?,
                    None => return Err("match: missing argument".into()),
                };
                let regex = Regex::new(&pattern)?;
                let (start, length) = match regex.find(&haystack) {
                    Some((start, end)) => (
                        haystack[..start].chars().count() as f64 + 1.0,
                        haystack[start..end].chars().count() as f64,
                    ),
                    None => (0.0, -1.0),
                };
                self.set("RSTART", Value::Number(start));
                self.set("RLENGTH", Value::Number(length));
                Value::Number(start)
            }
            "sprintf" => {
                let format = text(self, 0)?;
                let mut values = Vec::new();
                for argument in &arguments[1..] {
                    values.push(self.evaluate(argument)?);
                }
                Value::Text(format_values(&format, &values))
            }
            "int" => Value::Number(number(self, 0)?.trunc()),
            "sqrt" => Value::Number(number(self, 0)?.sqrt()),
            "exp" => Value::Number(number(self, 0)?.exp()),
            "log" => Value::Number(number(self, 0)?.ln()),
            "sin" => Value::Number(number(self, 0)?.sin()),
            "cos" => Value::Number(number(self, 0)?.cos()),
            "atan2" => {
                let y = number(self, 0)?;
                Value::Number(y.atan2(number(self, 1)?))
            }
            "rand" => {
                // xorshift64*, scaled to [0, 1).
                self.random ^= self.random >> 12;
                self.random ^= self.random << 25;
                self.random ^= self.random >> 27;
                let bits = self.random.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11;
                Value::Number(bits as f64 / (1u64 << 53) as f64)
            }
            "srand" => {
                let previous = self.seed;
                self.seed = match arguments.first() {
                    Some(_) => number(self, 0)?,
                    None => crate::text::now() as f64,
                };
                self.random = (self.seed as i64 as u64) ^ 0x9e37_79b9_7f4a_7c15;
                if self.random == 0 {
                    self.random = 1;
                }
                Value::Number(previous)
            }
            "tolower" => Value::Text(text(self, 0)?.to_ascii_lowercase()),
            "toupper" => Value::Text(text(self, 0)?.to_ascii_uppercase()),
            "utf" => {
                let code = number(self, 0)? as u32;
                Value::Text(char::from_u32(code).unwrap_or('\u{fffd}').to_string())
            }
            "system" => {
                let command = text(self, 0)?;
                if self.safe {
                    return Err("system is unsafe".into());
                }
                let _ = self.out.flush();
                let status = shell(&command).status();
                Value::Number(match status {
                    Ok(status) => f64::from(status.code().unwrap_or(1)),
                    Err(_) => -1.0,
                })
            }
            "close" => {
                let target = text(self, 0)?;
                if let Some(sink) = self.sinks.remove(&target) {
                    sink.close();
                }
                if let Some(source) = self.sources.remove(&target) {
                    source.close();
                }
                Value::Number(1.0)
            }
            "fflush" => {
                let target = match arguments.first() {
                    Some(_) => text(self, 0)?,
                    None => String::new(),
                };
                if target.is_empty() {
                    let _ = self.out.flush();
                    for sink in self.sinks.values_mut() {
                        sink.flush();
                    }
                    Value::Number(0.0)
                } else if let Some(sink) = self.sinks.get_mut(&target) {
                    sink.flush();
                    Value::Number(0.0)
                } else {
                    Value::Number(-1.0)
                }
            }
            other => return Err(format!("calling undefined function {other}")),
        };
        Ok(value)
    }

    fn call_user(
        &mut self,
        name: &str,
        function: &Function,
        arguments: &[Expr],
    ) -> Result<Value, String> {
        if self.depth >= MAX_DEPTH {
            return Err(format!("function {name} nests too deeply"));
        }
        let mut frame = HashMap::new();
        for (index, param) in function.params.iter().enumerate() {
            let value = match arguments.get(index) {
                Some(Expr::Variable(variable)) => match self.get(variable) {
                    Value::Uninit if function.array_params.contains(param) => {
                        Value::Array(self.array_id(variable))
                    }
                    value => value,
                },
                Some(argument) => self.evaluate(argument)?,
                None => Value::Uninit,
            };
            frame.insert(param.clone(), value);
        }
        for extra in arguments.iter().skip(function.params.len()) {
            self.evaluate(extra)?;
        }
        self.frames.push(frame);
        self.depth += 1;
        let flow = self.execute_all(&function.body);
        self.depth -= 1;
        self.frames.pop();
        match flow? {
            Flow::Exit => self.pending = Some(Flow::Exit),
            Flow::Next => self.pending = Some(Flow::Next),
            Flow::NextFile => self.pending = Some(Flow::NextFile),
            _ => {}
        }
        Ok(std::mem::replace(&mut self.return_value, Value::Uninit))
    }

    fn emit(&mut self, kind: Redirect, name: &str, text: &str) -> Result<(), String> {
        if self.safe {
            return Err("output redirection is unsafe".into());
        }
        if !self.sinks.contains_key(name) {
            let opened = match kind {
                Redirect::Write => std::fs::File::create(name).map(Sink::File),
                Redirect::Append => {
                    std::fs::OpenOptions::new().create(true).append(true).open(name).map(Sink::File)
                }
                Redirect::Pipe => {
                    let _ = self.out.flush();
                    shell(name).stdin(std::process::Stdio::piped()).spawn().map(Sink::Pipe)
                }
            };
            match opened {
                Ok(sink) => {
                    self.sinks.insert(name.to_string(), sink);
                }
                Err(error) => return Err(format!("can't redirect to {name}: {error}")),
            }
        }
        let sink = self.sinks.get_mut(name).expect("the sink was just inserted");
        sink.write(text.as_bytes()).map_err(|error| format!("can't write {name}: {error}"))
    }

    /// Flush every redirection and wait for each command a `|` started.
    fn finish(&mut self) {
        let _ = self.out.flush();
        for (_, sink) in std::mem::take(&mut self.sinks) {
            sink.close();
        }
        for (_, source) in std::mem::take(&mut self.sources) {
            source.close();
        }
    }

    fn execute_all(&mut self, statements: &[Statement]) -> Result<Flow, String> {
        for statement in statements {
            match self.execute(statement)? {
                Flow::Normal => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal)
    }

    fn execute(&mut self, statement: &Statement) -> Result<Flow, String> {
        let flow = self.execute_one(statement)?;
        if let Some(pending) = self.pending.take() {
            return Ok(pending);
        }
        Ok(flow)
    }

    fn loop_body(&mut self, body: &Statement) -> Result<Option<Flow>, String> {
        match self.execute(body)? {
            Flow::Break => Ok(Some(Flow::Normal)),
            Flow::Normal | Flow::Continue => Ok(None),
            other => Ok(Some(other)),
        }
    }

    fn execute_one(&mut self, statement: &Statement) -> Result<Flow, String> {
        match statement {
            Statement::Expression(expression) => {
                self.evaluate(expression)?;
                Ok(Flow::Normal)
            }
            Statement::Print(items, printf, redirect) => {
                let mut values = Vec::new();
                for item in items {
                    values.push(self.evaluate(item)?);
                }
                let text = if *printf {
                    let format = values.first().map(Value::text).unwrap_or_default();
                    format_values(&format, values.get(1..).unwrap_or(&[]))
                } else {
                    let separator = self.text_of("OFS");
                    let ending = self.text_of("ORS");
                    let format = self.text_of("OFMT");
                    if values.is_empty() {
                        format!("{}{ending}", self.record)
                    } else {
                        let texts: Vec<String> =
                            values.iter().map(|value| value.text_in(&format)).collect();
                        format!("{}{ending}", texts.join(&separator))
                    }
                };
                match redirect {
                    None => self
                        .out
                        .write_all(text.as_bytes())
                        .map_err(|error| format!("write error on stdout: {error}"))?,
                    Some((kind, target)) => {
                        let name = self.evaluate(target)?.text();
                        self.emit(*kind, &name, &text)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::If(condition, then, otherwise) => {
                if self.evaluate(condition)?.truthy() {
                    self.execute(then)
                } else if let Some(otherwise) = otherwise {
                    self.execute(otherwise)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Statement::While(condition, body) => {
                while self.evaluate(condition)?.truthy() {
                    if let Some(flow) = self.loop_body(body)? {
                        return Ok(flow);
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::DoWhile(body, condition) => {
                loop {
                    if let Some(flow) = self.loop_body(body)? {
                        return Ok(flow);
                    }
                    if !self.evaluate(condition)?.truthy() {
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
                    if let Some(condition) = condition
                        && !self.evaluate(condition)?.truthy()
                    {
                        break;
                    }
                    if let Some(flow) = self.loop_body(body)? {
                        return Ok(flow);
                    }
                    if let Some(increment) = increment {
                        self.evaluate(increment)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::ForIn(variable, array, body) => {
                let id = self.array_id(array);
                let keys: Vec<String> = self.arrays[id].keys().cloned().collect();
                for key in keys {
                    if !self.arrays[id].contains_key(&key) {
                        continue;
                    }
                    self.set(variable, Value::StrNum(key));
                    if let Some(flow) = self.loop_body(body)? {
                        return Ok(flow);
                    }
                }
                Ok(Flow::Normal)
            }
            Statement::Block(statements) => self.execute_all(statements),
            Statement::Next => Ok(Flow::Next),
            Statement::NextFile => Ok(Flow::NextFile),
            Statement::Exit(value) => {
                if let Some(value) = value {
                    self.exit_status = self.evaluate(value)?.number() as i32;
                }
                Ok(Flow::Exit)
            }
            Statement::Return(value) => {
                self.return_value = match value {
                    Some(value) => self.evaluate(value)?,
                    None => Value::Uninit,
                };
                Ok(Flow::Return)
            }
            Statement::Delete(array, key) => {
                let id = self.array_id(array);
                match key {
                    Some(key) => {
                        let key = self.key(key)?;
                        self.arrays[id].remove(&key);
                    }
                    None => self.arrays[id].clear(),
                }
                Ok(Flow::Normal)
            }
            Statement::Break => Ok(Flow::Break),
            Statement::Continue => Ok(Flow::Continue),
        }
    }

    fn run_rule(&mut self, rule: &Rule, index: usize) -> Result<Flow, String> {
        let applies = match &rule.pattern {
            None => true,
            Some(Pattern::Expression(expression)) => self.evaluate(expression)?.truthy(),
            Some(Pattern::Range(start, end)) => {
                if self.ranges[index] {
                    if self.evaluate(end)?.truthy() {
                        self.ranges[index] = false;
                    }
                    true
                } else if self.evaluate(start)?.truthy() {
                    if !self.evaluate(end)?.truthy() {
                        self.ranges[index] = true;
                    }
                    true
                } else {
                    false
                }
            }
        };
        if let Some(pending) = self.pending.take() {
            return Ok(pending);
        }
        if !applies {
            return Ok(Flow::Normal);
        }
        match &rule.action {
            Some(statements) => match self.execute_all(statements)? {
                flow @ (Flow::Next | Flow::NextFile | Flow::Exit) => Ok(flow),
                _ => Ok(Flow::Normal),
            },
            None => {
                let ending = self.text_of("ORS");
                let text = format!("{}{ending}", self.record);
                self.out
                    .write_all(text.as_bytes())
                    .map_err(|error| format!("write error on stdout: {error}"))?;
                Ok(Flow::Normal)
            }
        }
    }
}

fn arithmetic(operator: &str, left: f64, right: f64) -> Result<f64, String> {
    Ok(match operator {
        "+" => left + right,
        "-" => left - right,
        "*" => left * right,
        "/" => {
            if right == 0.0 {
                return Err("division by zero".into());
            }
            left / right
        }
        "%" => {
            if right == 0.0 {
                return Err("division by zero in %".into());
            }
            left % right
        }
        "^" => left.powf(right),
        other => return Err(format!("bad operator {other}")),
    })
}

/// awk's field splitting: a blank `fs` splits on runs of blanks, tabs
/// and newlines; one other character splits on itself (and newlines in
/// paragraph mode); a longer `fs` is a regular expression.
fn split_fields(text: &str, fs: &str, paragraph: bool) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    if fs == " " {
        return text
            .split([' ', '\t', '\n'])
            .filter(|piece| !piece.is_empty())
            .map(str::to_string)
            .collect();
    }
    let mut characters = fs.chars();
    if let (Some(separator), None) = (characters.next(), characters.next()) {
        return text
            .split(|ch| ch == separator || (paragraph && ch == '\n'))
            .map(str::to_string)
            .collect();
    }
    if fs.is_empty() {
        return text.chars().map(|ch| ch.to_string()).collect();
    }
    let Ok(regex) = Regex::new(fs) else {
        return vec![text.to_string()];
    };
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some((start, end)) = regex.find(rest) {
        if end == 0 {
            // An empty match at the front advances one character.
            let width = rest.chars().next().map_or(1, char::len_utf8);
            pieces.push(rest[..width].to_string());
            rest = &rest[width..];
            if rest.is_empty() {
                return pieces;
            }
            continue;
        }
        pieces.push(rest[..start].to_string());
        rest = &rest[end..];
    }
    pieces.push(rest.to_string());
    pieces
}

/// `name=value` as a command-line operand, its value's escapes read.
fn command_line_assignment(argument: &str) -> Option<(String, String)> {
    let (name, value) = argument.split_once('=')?;
    let mut characters = name.chars();
    let first = characters.next()?;
    if !(first.is_ascii_alphabetic() || first == '_')
        || !characters.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return None;
    }
    let tokens = lex(&format!("\"{}\"", value.replace('"', "\\\""))).ok()?;
    match tokens.first() {
        Some(Token::Text(text)) => Some((name.to_string(), text.clone())),
        _ => Some((name.to_string(), value.to_string())),
    }
}

fn compare(left: &Value, right: &Value) -> std::cmp::Ordering {
    if left.numeric() && right.numeric() {
        left.number().partial_cmp(&right.number()).unwrap_or(std::cmp::Ordering::Equal)
    } else {
        left.text().cmp(&right.text())
    }
}

#[derive(Default)]
struct Spec {
    minus: bool,
    plus: bool,
    space: bool,
    hash: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
}

impl Spec {
    /// Pad `body` (its sign already in front) to the width.
    fn pad(&self, sign: &str, body: String, numeric: bool) -> String {
        let length = sign.chars().count() + body.chars().count();
        if length >= self.width {
            return format!("{sign}{body}");
        }
        let fill = self.width - length;
        if self.minus {
            format!("{sign}{body}{}", " ".repeat(fill))
        } else if self.zero && numeric {
            format!("{sign}{}{body}", "0".repeat(fill))
        } else {
            format!("{}{sign}{body}", " ".repeat(fill))
        }
    }

    fn sign(&self, negative: bool) -> &'static str {
        if negative {
            "-"
        } else if self.plus {
            "+"
        } else if self.space {
            " "
        } else {
            ""
        }
    }
}

/// `%e` of a non-negative finite number, C's way: at least two exponent
/// digits and a sign.
fn exponent_form(value: f64, precision: usize, upper: bool, hash: bool) -> String {
    let text = format!("{value:.precision$e}");
    let (mantissa, exponent) = text.split_once('e').expect("an exponent");
    let exponent: i32 = exponent.parse().expect("exponent digits");
    let mut mantissa = mantissa.to_string();
    if hash && precision == 0 {
        mantissa.push('.');
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    let letter = if upper { 'E' } else { 'e' };
    format!("{mantissa}{letter}{sign}{:02}", exponent.abs())
}

fn strip_zeros(text: String) -> String {
    if !text.contains('.') {
        return text;
    }
    let (body, exponent) = match text.find(['e', 'E']) {
        Some(at) => (text[..at].to_string(), text[at..].to_string()),
        None => (text, String::new()),
    };
    let body = body.trim_end_matches('0').trim_end_matches('.').to_string();
    body + &exponent
}

/// `%g` of a non-negative finite number.
fn general_form(value: f64, precision: usize, upper: bool, hash: bool) -> String {
    let precision = precision.max(1);
    let exponent = if value == 0.0 {
        0
    } else {
        let text = format!("{:.*e}", precision - 1, value);
        text.split_once('e').expect("an exponent").1.parse::<i32>().expect("digits")
    };
    let text = if exponent < -4 || exponent >= precision as i32 {
        exponent_form(value, precision - 1, upper, hash)
    } else {
        let decimals = (precision as i32 - 1 - exponent).max(0) as usize;
        format!("{value:.decimals$}")
    };
    if hash { text } else { strip_zeros(text) }
}

/// C's `printf` over awk values: flags, `*` widths and precisions, and
/// the conversions `d i o x X u c s e E f F g G`.
fn format_values(format: &str, values: &[Value]) -> String {
    let mut out = String::new();
    let mut characters = format.chars().peekable();
    let mut next = 0;
    let take = |next: &mut usize| {
        let value = values.get(*next).cloned().unwrap_or(Value::Uninit);
        *next += 1;
        value
    };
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
        let mut spec = Spec::default();
        while let Some(&flag) = characters.peek() {
            match flag {
                '-' => spec.minus = true,
                '+' => spec.plus = true,
                ' ' => spec.space = true,
                '#' => spec.hash = true,
                '0' => spec.zero = true,
                _ => break,
            }
            characters.next();
        }
        if characters.peek() == Some(&'*') {
            characters.next();
            let width = take(&mut next).number() as i64;
            if width < 0 {
                spec.minus = true;
            }
            spec.width = width.unsigned_abs() as usize;
        } else {
            while let Some(digit) = characters.peek().and_then(|c| c.to_digit(10)) {
                spec.width = spec.width * 10 + digit as usize;
                characters.next();
            }
        }
        if characters.peek() == Some(&'.') {
            characters.next();
            let mut precision = 0usize;
            if characters.peek() == Some(&'*') {
                characters.next();
                precision = take(&mut next).number().max(0.0) as usize;
            } else {
                while let Some(digit) = characters.peek().and_then(|c| c.to_digit(10)) {
                    precision = precision * 10 + digit as usize;
                    characters.next();
                }
            }
            spec.precision = Some(precision);
        }
        while matches!(characters.peek(), Some('l' | 'h' | 'q' | 'L')) {
            characters.next();
        }
        let Some(verb) = characters.next() else {
            out.push('%');
            break;
        };
        let text = match verb {
            's' => {
                let text = take(&mut next).text();
                let text = match spec.precision {
                    Some(precision) => text.chars().take(precision).collect(),
                    None => text,
                };
                spec.pad("", text, false)
            }
            'c' => {
                let value = take(&mut next);
                let text = match value {
                    Value::Number(number) => {
                        char::from_u32(number as u32).map(String::from).unwrap_or_default()
                    }
                    other => other.text().chars().next().map(String::from).unwrap_or_default(),
                };
                spec.pad("", text, false)
            }
            'd' | 'i' | 'o' | 'x' | 'X' | 'u' => {
                let number = take(&mut next).number();
                let integer = if number.is_finite() { number.trunc() as i64 } else { 0 };
                let negative = integer < 0 && matches!(verb, 'd' | 'i');
                let mut digits = match verb {
                    'd' | 'i' => integer.unsigned_abs().to_string(),
                    'o' => format!("{:o}", integer as u64),
                    'x' => format!("{:x}", integer as u64),
                    'X' => format!("{:X}", integer as u64),
                    _ => (integer as u64).to_string(),
                };
                if let Some(precision) = spec.precision {
                    if digits.len() < precision {
                        digits = "0".repeat(precision - digits.len()) + &digits;
                    }
                    spec.zero = false;
                }
                let prefix = match verb {
                    'o' if spec.hash && !digits.starts_with('0') => "0",
                    'x' if spec.hash && integer != 0 => "0x",
                    'X' if spec.hash && integer != 0 => "0X",
                    _ => "",
                };
                let sign = if matches!(verb, 'd' | 'i') { spec.sign(negative) } else { "" };
                spec.pad(&format!("{sign}{prefix}"), digits, true)
            }
            'e' | 'E' | 'f' | 'F' | 'g' | 'G' => {
                let number = take(&mut next).number();
                let negative = number.is_sign_negative() && !number.is_nan();
                let magnitude = number.abs();
                let precision = spec.precision.unwrap_or(6);
                let upper = verb.is_ascii_uppercase();
                let body = if magnitude.is_nan() {
                    if upper { "NAN".into() } else { "nan".into() }
                } else if magnitude.is_infinite() {
                    if upper { "INF".into() } else { "inf".into() }
                } else {
                    match verb {
                        'e' | 'E' => exponent_form(magnitude, precision, upper, spec.hash),
                        'f' | 'F' => {
                            let mut text = format!("{magnitude:.precision$}");
                            if spec.hash && precision == 0 {
                                text.push('.');
                            }
                            text
                        }
                        _ => general_form(magnitude, precision, upper, spec.hash),
                    }
                };
                spec.pad(spec.sign(negative && !number.is_nan()), body, number.is_finite())
            }
            other => {
                out.push('%');
                other.to_string()
            }
        };
        out.push_str(&text);
    }
    out
}

/// C's `%.6g`, for the tools that print as Plan 9's `%g` does.
pub(crate) fn sprintf_g(value: f64) -> String {
    format_values("%.6g", &[Value::Number(value)])
}

const USAGE: &str = "usage: awk [-F fs] [-v var=value] [-safe] [-f progfile | 'prog'] [file ...]";

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut separator: Option<String> = None;
    let mut assignments = Vec::new();
    let mut program_files = Vec::new();
    let mut safe = false;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        if argument == "--" {
            index += 1;
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            break;
        }
        let value = |index: &mut usize| -> Option<String> {
            *index += 1;
            args.get(*index).cloned()
        };
        match argument {
            "-safe" => safe = true,
            "-f" => match value(&mut index) {
                Some(name) => program_files.push(name),
                None => {
                    let _ = writeln!(err, "awk: no program filename");
                    return 2;
                }
            },
            "-v" => match value(&mut index).as_deref().and_then(command_line_assignment) {
                Some(assignment) => assignments.push(assignment),
                None => {
                    let _ = writeln!(err, "{USAGE}");
                    return 2;
                }
            },
            _ if argument.starts_with("-F") => {
                let given = if argument.len() > 2 {
                    Some(argument[2..].to_string())
                } else {
                    value(&mut index)
                };
                match given {
                    // main.c's wart: t is a tab.
                    Some(fs) if fs == "t" => separator = Some("\t".into()),
                    Some(fs) => separator = Some(fs),
                    None => {
                        let _ = writeln!(err, "{USAGE}");
                        return 2;
                    }
                }
            }
            _ => {
                let _ = writeln!(err, "awk: unknown option {argument} ignored");
            }
        }
        index += 1;
    }
    let mut operands: Vec<String> = args[index.min(args.len())..].to_vec();
    let source = if program_files.is_empty() {
        if operands.is_empty() {
            let _ = writeln!(err, "{USAGE}");
            return 2;
        }
        operands.remove(0)
    } else {
        let mut source = String::new();
        for name in &program_files {
            match std::fs::read_to_string(name) {
                Ok(text) => {
                    source.push_str(&text);
                    source.push('\n');
                }
                Err(_) => {
                    let _ = writeln!(err, "awk: can't open file {name}");
                    return 2;
                }
            }
        }
        source
    };
    let mut argv = vec!["awk".to_string()];
    argv.extend(operands);
    match interpret(&source, separator, &assignments, &argv, safe, stdin, out) {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(err, "awk: {error}");
            2
        }
    }
}

fn compile(source: &str) -> Result<Program, String> {
    let tokens = lex(source)?;
    Parser::new(tokens).program()
}

/// Whether the program reads records at all: a main rule, or an `END`
/// action that counts them.  A `BEGIN`-only program leaves its input
/// unread (POSIX), so `awk 'BEGIN{…}'` at a terminal does not wait for one.
pub fn reads_input(source: &str) -> Result<bool, String> {
    let program = compile(source)?;
    Ok(!program.rules.is_empty() || !program.end.is_empty())
}

fn interpret(
    source: &str,
    separator: Option<String>,
    assignments: &[(String, String)],
    argv: &[String],
    safe: bool,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<i32, String> {
    let program = compile(source)?;
    let mut interpreter = Interpreter::new(&program, out, stdin, argv);
    interpreter.safe = safe;
    if let Some(separator) = separator {
        interpreter.set("FS", Value::Text(separator));
    }
    for (name, value) in assignments {
        interpreter.set(name, Value::StrNum(value.clone()));
    }
    let result = run_program(&program, &mut interpreter);
    interpreter.finish();
    result.map(|()| interpreter.exit_status)
}

fn run_program(program: &Program, interpreter: &mut Interpreter) -> Result<(), String> {
    let begin = interpreter.execute_all(&program.begin)?;
    if begin != Flow::Exit && (!program.rules.is_empty() || !program.end.is_empty()) {
        'records: while let Some(record) = interpreter.next_main_record()? {
            interpreter.set_record(record);
            for (index, rule) in program.rules.iter().enumerate() {
                match interpreter.run_rule(rule, index)? {
                    Flow::Next => break,
                    Flow::NextFile => {
                        interpreter.main = None;
                        break;
                    }
                    Flow::Exit => break 'records,
                    _ => {}
                }
            }
        }
    }
    interpreter.execute_all(&program.end)?;
    Ok(())
}

/// Run `source` over `input` — the tests' and callers' short form.
pub fn execute(
    source: &str,
    separator: Option<&str>,
    assignments: &[(String, String)],
    input: &str,
    out: &mut dyn Write,
) -> Result<i32, String> {
    let mut stdin = std::io::Cursor::new(input.as_bytes().to_vec());
    interpret(
        source,
        separator.map(str::to_string),
        assignments,
        &["awk".to_string()],
        false,
        &mut stdin,
        out,
    )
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
        let mut stdin = std::io::BufReader::new(Unread);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["BEGIN{printf \"%.3f\\n\", 1.0/3.0}".to_string()],
            &mut stdin,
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

    fn awk_fs(program: &str, separator: &str, input: &str) -> String {
        let mut out = Vec::new();
        execute(program, Some(separator), &[], input, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn run_args(parts: &[&str], input: &str) -> (i32, String, String) {
        let args: Vec<String> = parts.iter().map(|part| part.to_string()).collect();
        let mut stdin = std::io::Cursor::new(input.as_bytes().to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args, &mut stdin, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn fields_and_default_action() {
        assert_eq!(awk("{ print $1 }", "a b\nc d\n"), "a\nc\n");
        assert_eq!(awk("{ print $0 }", "a b\n"), "a b\n");
        assert_eq!(awk("{ print NF, $2 }", "a b c\n"), "3 b\n");
        assert_eq!(awk("1", "x\ny\n"), "x\ny\n");
        assert_eq!(awk("{ $2 = \"X\"; print }", "a b c\n"), "a X c\n");
        assert_eq!(awk("BEGIN { OFS = \"-\" } { $1 = $1; print }", "a b c\n"), "a-b-c\n");
        assert_eq!(awk("{ NF = 2; print }", "a b c\n"), "a b\n");
        assert_eq!(awk("{ print length }", "abc\n"), "3\n");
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
        assert_eq!(awk("$1 > 9", "10\n9\n"), "10\n", "fields compare as numbers");
        assert_eq!(awk("BEGIN { if (\"10\" < \"9\") print \"string\" }", ""), "string\n");
        assert_eq!(awk("BEGIN { if (x == \"\" && x == 0) print \"unset\" }", ""), "unset\n");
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
        assert_eq!(
            awk(
                "BEGIN { a[1,2] = 3; for (k in a) { split(k, p, SUBSEP); print p[1], p[2] }; if ((1,2) in a) print \"in\" }",
                ""
            ),
            "1 2\nin\n"
        );
        assert_eq!(awk("BEGIN { if (1) print \"a\"; else print \"b\" }", ""), "a\n");
    }

    #[test]
    fn builtins_and_printf() {
        assert_eq!(awk("BEGIN { print length(\"abc\") }", ""), "3\n");
        assert_eq!(awk("BEGIN { print substr(\"abcdef\", 2, 3) }", ""), "bcd\n");
        assert_eq!(awk("BEGIN { print substr(\"hello\", 0, 2) }", ""), "he\n", "run.c's m <= 0");
        assert_eq!(awk("BEGIN { print index(\"abcdef\", \"cd\") }", ""), "3\n");
        assert_eq!(
            awk("BEGIN { n = split(\"a:b:c\", parts, \":\"); print n, parts[2] }", ""),
            "3 b\n"
        );
        assert_eq!(
            awk("BEGIN { n = split(\"a1b22c\", parts, /[0-9]+/); print n, parts[3] }", ""),
            "3 c\n"
        );
        assert_eq!(awk("{ gsub(/o/, \"0\"); print }", "foo boo\n"), "f00 b00\n");
        assert_eq!(awk("{ sub(/o/, \"0\"); print }", "foo\n"), "f0o\n");
        assert_eq!(awk("{ sub(/o/, \"[&]\", $2); print }", "a foo\n"), "a f[o]o\n");
        assert_eq!(awk("BEGIN { printf \"%s=%d\\n\", \"x\", 4 }", ""), "x=4\n");
        assert_eq!(
            awk("BEGIN { printf(\"%5.2f|%-4s|%03d\\n\", 3.14159, \"ab\", 7) }", ""),
            " 3.14|ab  |007\n"
        );
        assert_eq!(
            awk(
                "BEGIN { printf \"%e %g %g %x %c%c\\n\", 1234.5, 0.0001, 1e10, 255, 65, \"hi\" }",
                ""
            ),
            "1.234500e+03 0.0001 1e+10 ff Ah\n"
        );
        assert_eq!(awk("BEGIN { printf \"%*d|%.*s\\n\", 4, 1, 2, \"abc\" }", ""), "   1|ab\n");
        assert_eq!(awk("BEGIN { print toupper(\"ab\"), tolower(\"CD\") }", ""), "AB cd\n");
        assert_eq!(awk("BEGIN { print int(3.9), sqrt(9), exp(0), log(1) }", ""), "3 3 1 0\n");
        assert_eq!(
            awk("BEGIN { print 1/3, 100000 * 100000, 0.1 + 0.2 }", ""),
            "0.333333 10000000000 0.3\n"
        );
        assert_eq!(
            awk("BEGIN { x = atan2(0, -1); printf \"%.4f %.1f %.1f\\n\", x, sin(0), cos(0) }", ""),
            "3.1416 0.0 1.0\n"
        );
        assert_eq!(
            awk(
                "BEGIN { print match(\"foobar\", /o+b/), RSTART, RLENGTH; print match(\"x\", /y/), RLENGTH }",
                ""
            ),
            "2 2 3\n0 -1\n"
        );
        assert_eq!(
            awk(
                "BEGIN { srand(1); a = rand(); srand(1); b = rand(); print (a == b), (a >= 0 && a < 1), srand(2) }",
                ""
            ),
            "1 1 1\n"
        );
        assert_eq!(awk("BEGIN { print utf(65) }", ""), "A\n");
    }

    #[test]
    fn functions_take_scalars_by_value_and_arrays_by_reference() {
        let program = "function fact(n) { return n <= 1 ? 1 : n * fact(n - 1) }
            function fill(a, n,   i) { for (i = 1; i <= n; i++) a[i] = i * i; i = 99 }
            function bump(x) { x++; return x }
            BEGIN { print fact(5); fill(sq, 3); print sq[3], length(sq), i; y = 1; print bump(y), y }";
        assert_eq!(awk(program, ""), "120\n9 3 \n2 1\n");
        let mut out = Vec::new();
        assert!(
            execute("function f(n) { return f(n) } BEGIN { f(1) }", None, &[], "", &mut out)
                .is_err()
        );
    }

    #[test]
    fn getline_reads_the_main_input_files_and_commands() {
        assert_eq!(awk("NR == 1 { getline; print \"got\", $0, NR }", "a\nb\nc\n"), "got b 2\n");
        assert_eq!(awk("{ getline line; print $0, line, NR }", "a\nb\n"), "a b 2\n");
        assert_eq!(awk("BEGIN { while ((getline line) > 0) n++; print n }", "a\nb\nc\n"), "3\n");
        let dir = crate::text::scratch("awk-getline");
        let file = dir.join("f");
        std::fs::write(&file, "one 1\ntwo 2\n").unwrap();
        let program = format!(
            "BEGIN {{ f = \"{}\"; while ((getline line < f) > 0) print \"[\" line \"]\"; close(f); getline < f; print $2, NR; print (getline x < \"/no/such\") }}",
            file.display()
        );
        assert_eq!(awk(&program, ""), "[one 1]\n[two 2]\n1 0\n-1\n");
        #[cfg(unix)]
        {
            assert_eq!(
                awk(
                    "BEGIN { \"echo hi there\" | getline; print $2; \"echo x\" | getline v; print v }",
                    ""
                ),
                "there\nx\n"
            );
            assert_eq!(awk("BEGIN { r = system(\"exit 3\"); print r }", ""), "3\n");
            let target = dir.join("out");
            let program = format!(
                "BEGIN {{ print \"b\" | \"sort > {0}\"; print \"a\" | \"sort > {0}\"; close(\"sort > {0}\"); while ((getline l < \"{0}\") > 0) print l }}",
                target.display()
            );
            assert_eq!(awk(&program, ""), "a\nb\n");
        }
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn argv_operands_and_assignments_are_read_in_turn() {
        let dir = crate::text::scratch("awk-argv");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, "a\n").unwrap();
        std::fs::write(&two, "b\nc\n").unwrap();
        let (code, out, _) = run_args(
            &[
                "{ print FILENAME == ARGV[1] ? 1 : 2, FNR, NR, x }",
                one.to_str().unwrap(),
                "x=7",
                two.to_str().unwrap(),
            ],
            "",
        );
        assert_eq!(code, 0);
        assert_eq!(out, "1 1 1 \n2 1 2 7\n2 2 3 7\n");
        let (_, out, _) =
            run_args(&["{ print; nextfile }", one.to_str().unwrap(), two.to_str().unwrap()], "");
        assert_eq!(out, "a\nb\n");
        let (_, out, _) = run_args(
            &["BEGIN { ARGV[1] = \"\" } { print }", one.to_str().unwrap()],
            "from stdin\n",
        );
        assert_eq!(out, "from stdin\n");
        let (code, _, err) = run_args(&["{ print }", "/no/such/file"], "");
        assert_eq!(code, 2);
        assert!(err.contains("can't open file /no/such/file"), "{err}");
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn exit_sets_the_status_and_still_runs_end() {
        let (code, out, _) = run_args(&["{ exit 3 } END { print \"end\", NR }"], "a\nb\n");
        assert_eq!((code, out.as_str()), (3, "end 1\n"));
    }

    #[test]
    fn separators_and_ranges() {
        assert_eq!(awk_fs("{ print $2 }", ",", "a,b\nc,d\n"), "b\nd\n");
        assert_eq!(awk_fs("{ print $2 }", "[0-9]+", "a12b3c\n"), "b\n");
        assert_eq!(awk("BEGIN { FS = \":\" } { print $2 }", "a:b\n"), "b\n");
        assert_eq!(run_args(&["-Ft", "{ print $2 }"], "a\tb c\n").1, "b c\n");
        assert_eq!(
            awk("BEGIN { RS = \"\" } { print NR \": \" $1 \"/\" $NF }", "a b\nc\n\n\nd\n"),
            "1: a/c\n2: d/d\n"
        );
        assert_eq!(awk("$1 == \"b\", $1 == \"d\" { print }", "a\nb\nc\nd\ne\n"), "b\nc\nd\n");
        assert_eq!(awk("BEGIN { exit 1 } END { print \"end\" }", "x\n"), "end\n");
        assert_eq!(awk("BEGIN { print ENVIRON[\"R9_AWK_NO_SUCH\"] == \"\" }", ""), "1\n");
    }

    #[test]
    fn each_record_is_acted_on_before_the_next_is_read() {
        let out = crate::text::feed::Shared::default();
        let mut stdin = crate::text::feed::Feed::new(&[b"a 1\n", b"b 2\n"], &out);
        let code =
            run(&["{ print $2 }".to_string()], &mut stdin, &mut out.clone(), &mut Vec::new());
        assert_eq!(code, 0);
        assert_eq!(stdin.seen.borrow()[1], "1\n");
        let mut stdin = crate::text::feed::Endless::new("y\n", 64);
        let mut out = Vec::new();
        assert_eq!(
            run(&["NR == 3 { exit } 1".to_string()], &mut stdin, &mut out, &mut Vec::new()),
            0
        );
        assert_eq!(out, b"y\ny\n");
    }
}
