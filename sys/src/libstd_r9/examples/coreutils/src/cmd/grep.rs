//! `grep` — search files for a Plan 9 regular expression (`grep(1)`).
//!
//! The pattern is `regexp(6)`, with a newline standing for `|` at the
//! lowest precedence.  `-i` folds both sides to lower case before the
//! match; matched lines are printed as they came.

use std::io::{BufRead, Write};

use crate::regex::Regex;
use crate::text;

#[derive(Default)]
struct Flags {
    count: bool,
    no_name: bool,
    fold: bool,
    names_only: bool,
    names_without: bool,
    number: bool,
    quiet: bool,
    invert: bool,
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (flags, patterns, files) = match parse(args, err) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let mut compiled = Vec::new();
    for pattern in &patterns {
        let pattern = newline_alternative(pattern);
        match Regex::new(&pattern) {
            Ok(regex) => compiled.push(regex),
            Err(error) => {
                let _ = writeln!(err, "grep: bad regexp `{pattern}`: {error}");
                return 2;
            }
        }
    }
    let stdin_name = "stdin";
    let multiple = files.len() > 1;
    let mut any = false;
    let mut failed = false;
    let sources: Vec<Option<&str>> =
        if files.is_empty() { vec![None] } else { files.iter().map(|f| Some(*f)).collect() };
    for source in sources {
        let name = source.unwrap_or(stdin_name);
        let read_name = source.unwrap_or("-");
        let mut input = match text::open_input(read_name, stdin) {
            Ok(input) => input,
            Err(error) => {
                if !flags.quiet {
                    let _ = writeln!(err, "grep: can't open {name}: {error}");
                }
                failed = true;
                continue;
            }
        };
        let mut selected = 0u64;
        let mut line = Vec::new();
        let mut number = 0u64;
        loop {
            let newline = match text::next_line(&mut input, &mut line) {
                Ok(Some(newline)) => newline,
                Ok(None) => break,
                Err(error) => {
                    let _ = writeln!(err, "grep: read error on {name}: {error}");
                    break;
                }
            };
            number += 1;
            let mut haystack = String::from_utf8_lossy(&line).into_owned();
            if flags.fold {
                haystack = haystack.to_lowercase();
            }
            let matched = compiled.iter().any(|regex| regex.is_match(&haystack));
            if matched == flags.invert {
                continue;
            }
            selected += 1;
            any = true;
            if flags.quiet || flags.count || flags.names_only || flags.names_without {
                continue;
            }
            let labelled = multiple && !flags.no_name;
            if labelled {
                let _ = write!(out, "{name}:");
            }
            if flags.number {
                let _ = write!(out, "{number}: ");
            }
            // main.c writes an unterminated last line as it came unless it labels it.
            let _ = out.write_all(&line);
            if newline || labelled {
                let _ = out.write_all(b"\n");
            }
            let _ = out.flush();
        }
        if flags.count && !flags.quiet {
            if multiple && !flags.no_name {
                let _ = write!(out, "{name}:");
            }
            let _ = writeln!(out, "{selected}");
        }
        if flags.names_only && selected > 0 && !flags.quiet {
            let _ = text::write_line(out, name.as_bytes());
        }
        if flags.names_without && selected == 0 && !flags.quiet {
            let _ = text::write_line(out, name.as_bytes());
        }
    }
    if failed {
        2
    } else if any {
        0
    } else {
        1
    }
}

/// `grep`'s added grammar: a newline, or `\n`, is `|` at the lowest
/// precedence.
fn newline_alternative(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some('n') => out.push('|'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            '\n' => out.push('|'),
            other => out.push(other),
        }
    }
    out
}

fn parse<'a>(
    args: &'a [String],
    err: &mut dyn Write,
) -> Result<(Flags, Vec<String>, Vec<&'a str>), i32> {
    let mut flags = Flags::default();
    let mut patterns: Vec<String> = Vec::new();
    let mut files = Vec::new();
    let mut pattern_file: Option<String> = None;
    let mut index = 0;
    let mut options = true;
    while index < args.len() {
        let argument = &args[index];
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut at = 0;
            while at < letters.len() {
                let letter = letters[at];
                match letter {
                    'c' => flags.count = true,
                    'h' => flags.no_name = true,
                    'i' => flags.fold = true,
                    'l' => flags.names_only = true,
                    'L' => flags.names_without = true,
                    'n' => flags.number = true,
                    's' => flags.quiet = true,
                    'v' => flags.invert = true,
                    'b' => {}
                    'e' | 'f' => {
                        let attached: String = letters[at + 1..].iter().collect();
                        let value = if attached.is_empty() {
                            index += 1;
                            match args.get(index) {
                                Some(value) => value.clone(),
                                None => {
                                    let _ = writeln!(
                                        err,
                                        "grep: option -{letter} requires an argument"
                                    );
                                    return Err(2);
                                }
                            }
                        } else {
                            attached
                        };
                        if letter == 'e' {
                            patterns.push(value);
                        } else {
                            pattern_file = Some(value);
                        }
                        break;
                    }
                    other => {
                        let _ = writeln!(err, "grep: unknown option -{other}");
                        return Err(2);
                    }
                }
                at += 1;
            }
        } else {
            files.push(argument.as_str());
        }
        index += 1;
    }
    if let Some(path) = &pattern_file {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = writeln!(err, "grep: can't open {path}: {error}");
                return Err(2);
            }
        };
        for line in text::lines(&bytes) {
            patterns.push(String::from_utf8_lossy(&line).into_owned());
        }
    }
    if patterns.is_empty() {
        if files.is_empty() {
            let _ =
                writeln!(err, "usage: grep [-bchiLlnsv] [-e pattern] [-f patternfile] [file ...]");
            return Err(2);
        }
        patterns.push(files.remove(0).to_string());
    }
    Ok((flags, patterns, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_is_written_before_the_next_line_is_read() {
        let out = crate::text::feed::Shared::default();
        let mut stdin = crate::text::feed::Feed::new(&[b"a\n", b"b\n", b"ab"], &out);
        let code = run(&["a".to_string()], &mut stdin, &mut out.clone(), &mut Vec::new());
        assert_eq!(code, 0);
        assert_eq!(stdin.seen.borrow()[1], "a\n");
        assert_eq!(out.text(), "a\nab", "an unterminated last line stays unterminated");
    }

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn run_it(parts: &[&str], input: &[u8]) -> (i32, String) {
        let mut stdin = std::io::Cursor::new(input.to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(parts), &mut stdin, &mut out, &mut err);
        (code, String::from_utf8_lossy(&out).into_owned())
    }

    #[test]
    fn selects_matching_lines() {
        let input = b"alpha\nbeta\ngamma\n";
        assert_eq!(run_it(&["a$"], input), (0, "alpha\nbeta\ngamma\n".into()));
        assert_eq!(run_it(&["^b"], input), (0, "beta\n".into()));
        assert_eq!(run_it(&["-v", "^b"], input), (0, "alpha\ngamma\n".into()));
        assert_eq!(run_it(&["zzz"], input), (1, String::new()));
    }

    #[test]
    fn counts_numbers_and_names() {
        let input = b"one\ntwo\nthree\n";
        assert_eq!(run_it(&["-c", "o"], input), (0, "2\n".into()));
        assert_eq!(run_it(&["-n", "t"], input), (0, "2: two\n3: three\n".into()));
        assert_eq!(run_it(&["-l", "one"], input), (0, "stdin\n".into()));
        assert_eq!(run_it(&["-L", "one"], input), (0, String::new()));
        assert_eq!(run_it(&["-L", "zzz"], input), (1, "stdin\n".into()));
    }

    #[test]
    fn case_folding_and_alternatives() {
        let input = b"Hello\nworld\n";
        assert_eq!(run_it(&["-i", "hello"], input), (0, "Hello\n".into()));
        assert_eq!(run_it(&["hello\\nworld"], input), (0, "world\n".into()));
        assert_eq!(run_it(&["-e", "hello", "-e", "world"], input), (0, "world\n".into()));
    }

    #[test]
    fn files_are_named_when_there_are_several() {
        let dir = text::scratch("grep");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"hit\nmiss\n").unwrap();
        std::fs::write(&two, b"miss\nhit\n").unwrap();
        let mut stdin = std::io::Cursor::new(Vec::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["hit", one.to_str().unwrap(), two.to_str().unwrap()]),
            &mut stdin,
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("one:hit"), "{text}");
        assert!(text.contains("two:hit"), "{text}");
        text::remove_scratch(&dir);
    }

    #[test]
    fn bad_patterns_and_missing_files() {
        let (code, _) = run_it(&["("], b"x\n");
        assert_eq!(code, 2);
        let (code, _) = run_it(&["-e"], b"x\n");
        assert_eq!(code, 2);
    }
}
