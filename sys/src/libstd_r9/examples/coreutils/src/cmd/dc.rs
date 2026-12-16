//! `dc` — the stack calculator (`dc(1)`).
//!
//! Numbers and strings are pushed; the operators of `dc` take their
//! operands from the stack.  The arithmetic is [`crate::big::BigDec`],
//! shared with `bc`.

use std::collections::HashMap;
use std::io::{BufRead, Write};

use crate::big::BigDec;
use crate::cmd::bc::format_in_base;

#[derive(Clone, Debug)]
enum Value {
    Number(BigDec),
    Text(String),
}

pub struct Dc<'a> {
    stack: Vec<Value>,
    registers: HashMap<char, Value>,
    scale: usize,
    ibase: u32,
    obase: u32,
    out: &'a mut dyn Write,
    quit: bool,
}

impl<'a> Dc<'a> {
    pub fn new(out: &'a mut dyn Write) -> Dc<'a> {
        Dc {
            stack: Vec::new(),
            registers: HashMap::new(),
            scale: 0,
            ibase: 10,
            obase: 10,
            out,
            quit: false,
        }
    }

    fn push_number(&mut self, value: BigDec) {
        self.stack.push(Value::Number(value));
    }

    fn pop_value(&mut self) -> Result<Value, String> {
        self.stack.pop().ok_or_else(|| "stack empty".to_string())
    }

    fn pop_number(&mut self) -> Result<BigDec, String> {
        match self.pop_value()? {
            Value::Number(value) => Ok(value),
            Value::Text(_) => Err("number expected".into()),
        }
    }

    fn binary(&mut self, operator: &str) -> Result<(), String> {
        let right = self.pop_number()?;
        let left = self.pop_number()?;
        let value = match operator {
            "+" => left.add(&right),
            "-" => left.sub(&right),
            "*" => left.mul(&right, self.scale),
            "/" => left.div(&right, self.scale)?,
            "%" => left.modulo(&right, self.scale)?,
            "^" => {
                let exponent = right.to_i64().ok_or("exponent is not an integer")?;
                left.pow(exponent, self.scale)?
            }
            other => return Err(format!("bad operator {other}")),
        };
        self.push_number(value);
        Ok(())
    }

    fn text_of(&self, value: &Value) -> String {
        match value {
            Value::Number(number) => {
                if self.obase == 10 {
                    number.to_string()
                } else {
                    format_in_base(number, self.obase)
                }
            }
            Value::Text(text) => text.clone(),
        }
    }

    fn print(&mut self, newline: bool) -> Result<(), String> {
        let value = self.pop_value()?;
        let text = self.text_of(&value);
        if newline {
            let _ = writeln!(self.out, "{text}");
        } else {
            let _ = write!(self.out, "{text}");
        }
        Ok(())
    }

    fn run_register(&mut self, name: char) -> Result<(), String> {
        match self.registers.get(&name).cloned() {
            Some(Value::Text(text)) => self.execute(&text),
            Some(value) => {
                self.stack.push(value);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Run one source string.  A macro's body is run by the same machine.
    pub fn execute(&mut self, source: &str) -> Result<(), String> {
        let characters: Vec<char> = source.chars().collect();
        let mut index = 0;
        while index < characters.len() && !self.quit {
            let character = characters[index];
            index += 1;
            match character {
                ' ' | '\t' | '\r' | '\n' => {}
                '#' => {
                    while index < characters.len() && characters[index] != '\n' {
                        index += 1;
                    }
                }
                '0'..='9' | '.' | '_' => {
                    let mut text = String::new();
                    let mut negative = false;
                    if character == '_' {
                        negative = true;
                    } else {
                        text.push(character);
                    }
                    while index < characters.len()
                        && (characters[index].is_ascii_hexdigit() || characters[index] == '.')
                    {
                        text.push(characters[index]);
                        index += 1;
                    }
                    let mut value = parse_number(&text, self.ibase)?;
                    if negative {
                        value = value.negate();
                    }
                    self.push_number(value);
                }
                '[' => {
                    let mut depth = 1;
                    let mut text = String::new();
                    while index < characters.len() {
                        let character = characters[index];
                        index += 1;
                        if character == '[' {
                            depth += 1;
                        } else if character == ']' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        text.push(character);
                    }
                    self.stack.push(Value::Text(text));
                }
                '+' | '-' | '*' | '/' | '%' | '^' => self.binary(&character.to_string())?,
                'v' => {
                    let value = self.pop_number()?;
                    self.push_number(value.sqrt(self.scale)?);
                }
                'p' => self.print(true)?,
                'n' => self.print(false)?,
                'f' => {
                    let values: Vec<Value> = self.stack.iter().rev().cloned().collect();
                    for value in values {
                        let text = self.text_of(&value);
                        let _ = writeln!(self.out, "{text}");
                    }
                }
                'c' => self.stack.clear(),
                'd' => {
                    let value = self.pop_value()?;
                    self.stack.push(value.clone());
                    self.stack.push(value);
                }
                'r' => {
                    if self.stack.len() < 2 {
                        return Err("stack empty".into());
                    }
                    let length = self.stack.len();
                    self.stack.swap(length - 1, length - 2);
                }
                'z' => self.push_number(BigDec::from_i64(self.stack.len() as i64, 0)),
                'k' => self.scale = self.pop_number()?.to_i64().unwrap_or(0).max(0) as usize,
                'K' => self.push_number(BigDec::from_i64(self.scale as i64, 0)),
                'i' => self.ibase = self.pop_number()?.to_i64().unwrap_or(10).clamp(2, 36) as u32,
                'I' => self.push_number(BigDec::from_i64(i64::from(self.ibase), 0)),
                'o' => self.obase = self.pop_number()?.to_i64().unwrap_or(10).clamp(2, 36) as u32,
                'O' => self.push_number(BigDec::from_i64(i64::from(self.obase), 0)),
                's' => {
                    let Some(name) = characters.get(index).copied() else {
                        return Err("s needs a register".into());
                    };
                    index += 1;
                    let value = self.pop_value()?;
                    self.registers.insert(name, value);
                }
                'l' => {
                    let Some(name) = characters.get(index).copied() else {
                        return Err("l needs a register".into());
                    };
                    index += 1;
                    let value = self
                        .registers
                        .get(&name)
                        .cloned()
                        .unwrap_or(Value::Number(BigDec::zero(0)));
                    self.stack.push(value);
                }
                'x' => {
                    let value = self.pop_value()?;
                    if let Value::Text(text) = value {
                        self.execute(&text)?;
                    }
                }
                'q' => self.quit = true,
                'Q' => {
                    let _ = self.pop_value();
                    self.quit = true;
                }
                '=' | '<' | '>' => {
                    let Some(name) = characters.get(index).copied() else {
                        return Err("comparison needs a register".into());
                    };
                    index += 1;
                    let right = self.pop_number()?;
                    let left = self.pop_number()?;
                    let condition = match character {
                        '=' => left.cmp(&right) == std::cmp::Ordering::Equal,
                        '<' => left.cmp(&right) == std::cmp::Ordering::Less,
                        _ => left.cmp(&right) == std::cmp::Ordering::Greater,
                    };
                    if condition {
                        self.run_register(name)?;
                    }
                }
                '!' => {
                    let value = self.pop_number()?;
                    self.push_number(BigDec::from_i64(i64::from(value.is_zero()), 0));
                }
                'P' => {
                    let value = self.pop_value()?;
                    let text = self.text_of(&value);
                    let _ = write!(self.out, "{text}");
                }
                'a' => {
                    let value = self.pop_number()?;
                    let code = value.to_i64().unwrap_or(0) as u8 as char;
                    self.push_number(BigDec::from_i64(i64::from(code as u32), 0));
                }
                '?' => {}
                other => return Err(format!("unknown command {other}")),
            }
        }
        Ok(())
    }
}

fn parse_number(text: &str, base: u32) -> Result<BigDec, String> {
    if base == 10 {
        return BigDec::parse(text);
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let mut value = crate::big::BigInt::zero();
    for character in whole.chars() {
        let digit = character.to_digit(base).ok_or_else(|| format!("bad digit {character}"))?;
        value = value
            .mul(&crate::big::BigInt::from_i64(i64::from(base)))
            .add(&crate::big::BigInt::from_i64(i64::from(digit)));
    }
    if fraction.is_empty() {
        return Ok(BigDec { value, scale: 0 });
    }
    for character in fraction.chars() {
        let digit = character.to_digit(base).ok_or_else(|| format!("bad digit {character}"))?;
        value = value
            .mul(&crate::big::BigInt::from_i64(i64::from(base)))
            .add(&crate::big::BigInt::from_i64(i64::from(digit)));
    }
    let denominator = crate::big::BigInt::from_i64(i64::from(base)).pow(fraction.len() as u32);
    BigDec { value, scale: 0 }.div(&BigDec { value: denominator, scale: 0 }, fraction.len())
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut expressions = Vec::new();
    let mut file = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-e" => {
                index += 1;
                match args.get(index) {
                    Some(text) => expressions.push(text.clone()),
                    None => {
                        let _ = writeln!(err, "usage: dc [-e expression] [file]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: dc [-e expression] [file]");
                return 2;
            }
            other => file = Some(other.to_string()),
        }
        index += 1;
    }
    let mut machine = Dc::new(out);
    let mut failed = false;
    for expression in &expressions {
        if let Err(error) = machine.execute(expression) {
            let _ = writeln!(err, "dc: {error}");
            failed = true;
        }
    }
    if let Some(name) = file {
        match std::fs::File::open(&name) {
            Ok(file) => failed |= machine.feed(&mut std::io::BufReader::new(file), err),
            Err(error) => {
                let _ = writeln!(err, "dc: {name}: {error}");
                return 1;
            }
        }
    }
    if !machine.quit {
        failed |= machine.feed(stdin, err);
    }
    let _ = machine.out.flush();
    i32::from(failed)
}

impl Dc<'_> {
    /// Run the input a line at a time, a bracketed string that spans lines
    /// waiting for its close; the answers are flushed before the next read.
    /// `true` when a command failed.
    fn feed(&mut self, input: &mut dyn BufRead, err: &mut dyn Write) -> bool {
        let mut failed = false;
        let mut pending = String::new();
        let mut line = Vec::new();
        while !self.quit {
            match crate::text::next_line(input, &mut line) {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    let _ = writeln!(err, "dc: {error}");
                    return true;
                }
            }
            pending.push_str(&String::from_utf8_lossy(&line));
            pending.push('\n');
            if open_brackets(&pending) {
                continue;
            }
            if let Err(error) = self.execute(&pending) {
                let _ = writeln!(err, "dc: {error}");
                failed = true;
            }
            pending.clear();
            let _ = self.out.flush();
        }
        if !pending.is_empty()
            && !self.quit
            && let Err(error) = self.execute(&pending)
        {
            let _ = writeln!(err, "dc: {error}");
            failed = true;
        }
        failed
    }
}

/// Whether a `[` string is still open at the end of `source`, comments
/// and register names (`sa`, `l[`…) aside.
fn open_brackets(source: &str) -> bool {
    let mut depth = 0usize;
    let mut characters = source.chars();
    while let Some(character) = characters.next() {
        match character {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            '#' if depth == 0 => {
                for skipped in characters.by_ref() {
                    if skipped == '\n' {
                        break;
                    }
                }
            }
            's' | 'l' | 'S' | 'L' | ':' | ';' | '<' | '>' | '=' if depth == 0 => {
                characters.next();
            }
            _ => {}
        }
    }
    depth > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dc(source: &str) -> String {
        let mut out = Vec::new();
        {
            let mut machine = Dc::new(&mut out);
            machine.execute(source).unwrap();
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn each_line_is_answered_before_the_next_is_read() {
        let out = crate::text::feed::Shared::default();
        let mut stdin = crate::text::feed::Feed::new(
            &[b"2 3 + p\n", b"[1\n", b"p] x\n", b"q\n", b"9 p\n"],
            &out,
        );
        assert_eq!(run(&[], &mut stdin, &mut out.clone(), &mut Vec::new()), 0);
        let seen = stdin.seen.borrow();
        assert_eq!(seen[1], "5\n");
        assert_eq!(seen[2], "5\n", "an open string waits for its close");
        assert_eq!(seen[3], "5\n1\n");
        assert_eq!(seen.len(), 4, "nothing is read after q");
    }

    #[test]
    fn brackets_and_register_names() {
        assert!(open_brackets("[abc"));
        assert!(!open_brackets("[a[b]c]"));
        assert!(!open_brackets("s[ l[ # [\n"));
    }

    #[test]
    fn arithmetic_is_postfix() {
        assert_eq!(dc("2 3 + p"), "5\n");
        assert_eq!(dc("10 3 / p"), "3\n");
        assert_eq!(dc("5 k 10 3 / p"), "3.33333\n");
        assert_eq!(dc("2 10 ^ p"), "1024\n");
        assert_eq!(dc("10 3 % p"), "1\n");
        assert_eq!(dc("2 v p"), "1\n");
        assert_eq!(dc("2 k 1 v p"), "1.00\n");
    }

    #[test]
    fn registers_and_strings() {
        assert_eq!(dc("5 sa la p"), "5\n");
        assert_eq!(dc("2 3 + sa 4 la * p"), "20\n");
        assert_eq!(dc("1 d + p"), "2\n");
        assert_eq!(dc("1 2 r p"), "1\n");
        assert_eq!(dc("2 3 [x] f"), "x\n3\n2\n");
        assert_eq!(dc("[5 6 + p] x"), "11\n");
    }

    #[test]
    fn comparisons_and_macros() {
        assert_eq!(dc("[[equal]p] sa 1 1 =a"), "equal\n");
        assert_eq!(dc("[[less]p] sa 1 2 <a"), "less\n");
        assert_eq!(dc("0 ! p"), "1\n");
        assert_eq!(dc("3 z p"), "1\n");
        assert_eq!(dc("[[yes]p] sa 5 sp 5 lp =a"), "yes\n");
    }
}
