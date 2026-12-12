//! `dial/` — the small pieces a dial script is made of: `expect`, `drain`,
//! `pass` and `at`.

use std::io::{Read, Write};

use crate::cli::Args;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Expect(String),
    Send(Vec<u8>),
    Timeout(u64),
}

/// Parse a script of `expect "text"`, `send "text"` and `timeout n` lines.
/// A backslash escapes `n`, `r`, `t`, `\` and `"`.
pub fn parse_script(text: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        match verb {
            "expect" => out.push(Step::Expect(unquote(rest)?)),
            "send" => out.push(Step::Send(unquote(rest)?.into_bytes())),
            "timeout" => {
                let ms = rest.parse().map_err(|_| format!("line {}: bad timeout {rest}", n + 1))?;
                out.push(Step::Timeout(ms));
            }
            other => return Err(format!("line {}: unknown step {other}", n + 1)),
        }
    }
    Ok(out)
}

fn unquote(text: &str) -> Result<String, String> {
    let text = text.trim();
    let inner = if (text.starts_with('"') && text.ends_with('"')) || (text.starts_with('\'') && text.ends_with('\'')) {
        &text[1..text.len() - 1]
    } else {
        text
    };
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Ok(out)
}

/// Run a script: read until each expectation, or send.  `Timeout` steps
/// are advisory and do not sleep in the pure runner.
pub fn run_script(
    steps: &[Step],
    input: &mut dyn Read,
    output: &mut dyn Write,
) -> Result<usize, String> {
    let mut sent = 0;
    for step in steps {
        match step {
            Step::Send(data) => {
                output.write_all(data).map_err(|e| e.to_string())?;
                output.flush().map_err(|e| e.to_string())?;
                sent += 1;
            }
            Step::Expect(pattern) => {
                if !expect(input, pattern.as_bytes())? {
                    return Err(format!("timeout waiting for {pattern:?}"));
                }
            }
            Step::Timeout(_) => {}
        }
    }
    Ok(sent)
}

fn expect(input: &mut dyn Read, pattern: &[u8]) -> Result<bool, String> {
    if pattern.is_empty() {
        return Ok(true);
    }
    let mut seen = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match input.read(&mut b) {
            Ok(0) => return Ok(false),
            Ok(_) => {
                seen.push(b[0]);
                if seen.ends_with(pattern) {
                    return Ok(true);
                }
                if seen.len() > pattern.len() * 4 + 4096 {
                    seen.drain(..seen.len() - pattern.len() * 2);
                }
            }
            Err(e) => return Err(format!("read: {e}")),
        }
    }
}

/// `expect [-f script] [script...]`: run an expect script over standard
/// streams.
pub fn cmd_expect(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "expect: {e}");
            return 2;
        }
    };
    let text = match a.value('f') {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(stderr, "expect: {path}: {e}");
                return 1;
            }
        },
        None => a.operands.join("\n"),
    };
    let steps = match parse_script(&text) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "expect: {e}");
            return 2;
        }
    };
    match run_script(&steps, stdin, stdout) {
        Ok(_) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "expect: {e}");
            1
        }
    }
}

/// `drain [-o file]`: consume a stream and report its length.
pub fn cmd_drain(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "o") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "drain: {e}");
            return 2;
        }
    };
    let mut sink: Box<dyn Write> = match a.value('o') {
        Some(path) => match std::fs::File::create(path) {
            Ok(f) => Box::new(f),
            Err(e) => {
                let _ = writeln!(stderr, "drain: {path}: {e}");
                return 1;
            }
        },
        None => Box::new(std::io::sink()),
    };
    let mut total = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total += n as u64;
                if sink.write_all(&buf[..n]).is_err() {
                    return 1;
                }
            }
            Err(e) => {
                let _ = writeln!(stderr, "drain: {e}");
                return 1;
            }
        }
    }
    let _ = writeln!(stdout, "{total} bytes drained");
    0
}

/// `pass`: copy standard input to standard output.
pub fn cmd_pass(_args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    match std::io::copy(stdin, stdout) {
        Ok(_) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "pass: {e}");
            1
        }
    }
}

/// `at [-n number]`: the Hayes attention sequence, or a dial script.
pub fn cmd_at(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "n") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "at: {e}");
            return 2;
        }
    };
    if let Some(number) = a.value('n') {
        for cmd in crate::remote::con::dial_script(number) {
            let _ = write!(stdout, "{cmd}");
        }
    } else {
        let _ = write!(stdout, "AT\r");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_parse_and_run() {
        let steps = parse_script("expect \"login:\"\nsend \"glenda\\n\"\nexpect \"$\"\n").unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1], Step::Send(b"glenda\n".to_vec()));
        let mut input = std::io::Cursor::new(b"login: glenda\n$ ".to_vec());
        let mut out = Vec::new();
        assert_eq!(run_script(&steps, &mut input, &mut out).unwrap(), 1);
        assert_eq!(out, b"glenda\n");
    }

    #[test]
    fn a_missing_expectation_is_an_error() {
        let steps = parse_script("expect \"never\"\n").unwrap();
        let mut input = std::io::Cursor::new(b"nothing".to_vec());
        let mut out = Vec::new();
        assert!(run_script(&steps, &mut input, &mut out).is_err());
    }

    #[test]
    fn at_dial_script() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(cmd_at(&["-n".into(), "5551234".into()], &mut out, &mut err), 0);
        assert!(String::from_utf8(out).unwrap().contains("ATDT5551234\r"));
    }
}
