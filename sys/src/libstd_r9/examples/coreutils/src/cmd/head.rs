//! `head` — the first part of a file.
//!
//! `head [-n lines] [-c bytes] [file ...]`, ten lines by default.  With
//! several files each is named, as the Plan 9 tools name their inputs.

use std::io::{BufRead, Write};

use crate::text;

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut lines = 10usize;
    let mut bytes = None;
    let mut files = Vec::new();
    let mut index = 0;
    let mut options = true;
    while index < args.len() {
        let argument = &args[index];
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            let rest = &argument[1..];
            if rest.chars().all(|ch| ch.is_ascii_digit()) && !rest.is_empty() {
                lines = rest.parse().unwrap_or(10);
            } else {
                let letters: Vec<char> = rest.chars().collect();
                let letter = letters[0];
                if letter != 'n' && letter != 'c' {
                    let _ = writeln!(err, "head: unknown option -{letter}");
                    return 2;
                }
                let attached: String = letters[1..].iter().collect();
                let value = if attached.is_empty() {
                    index += 1;
                    match args.get(index) {
                        Some(value) => value.clone(),
                        None => {
                            let _ = writeln!(err, "head: option -{letter} requires an argument");
                            return 2;
                        }
                    }
                } else {
                    attached
                };
                let parsed: usize = match value.parse() {
                    Ok(parsed) => parsed,
                    Err(_) => {
                        let _ = writeln!(err, "head: bad count {value}");
                        return 2;
                    }
                };
                if letter == 'n' {
                    lines = parsed;
                } else {
                    bytes = Some(parsed);
                }
            }
        } else {
            files.push(argument.as_str());
        }
        index += 1;
    }
    let names: Vec<&str> = if files.is_empty() { vec!["-"] } else { files };
    let mut status = 0;
    for (number, name) in names.iter().enumerate() {
        let input = match text::read_source(name, stdin) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = writeln!(err, "head: can't open {name}: {error}");
                status = 1;
                continue;
            }
        };
        if names.len() > 1 {
            if number > 0 {
                let _ = out.write_all(b"\n");
            }
            let label = if *name == "-" { "standard input" } else { name };
            let _ = writeln!(out, "==> {label} <==");
        }
        let result = if let Some(count) = bytes {
            out.write_all(&input[..input.len().min(count)])
        } else {
            text::write_lines(out, &text::lines(&input).into_iter().take(lines).collect::<Vec<_>>())
        };
        if result.is_err() {
            status = 1;
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn ten_lines_by_default_and_n_and_c() {
        let input = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";
        assert_eq!(run_it(&[], input).1, "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
        assert_eq!(run_it(&["-n", "2"], input).1, "1\n2\n");
        assert_eq!(run_it(&["-3"], input).1, "1\n2\n3\n");
        assert_eq!(run_it(&["-c", "3"], input).1, "1\n2");
    }

    #[test]
    fn several_files_are_named() {
        let dir = text::scratch("head");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"a\n").unwrap();
        std::fs::write(&two, b"b\n").unwrap();
        let mut stdin = std::io::Cursor::new(Vec::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&[one.to_str().unwrap(), two.to_str().unwrap()]),
            &mut stdin,
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("==> ") && text.contains("one"), "{text}");
        assert!(text.contains("==> ") && text.contains("two"), "{text}");
        text::remove_scratch(&dir);
    }

    #[test]
    fn missing_file_and_bad_count() {
        let dir = text::scratch("head-bad");
        let missing = dir.join("missing");
        assert_eq!(run_it(&[missing.to_str().unwrap()], b"").0, 1);
        assert_eq!(run_it(&["-n", "x"], b"").0, 2);
        text::remove_scratch(&dir);
    }
}
