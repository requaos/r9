//! `tail` — the last part of a file (`tail(1)`).
//!
//! `tail [±number[lbc][rf]] [file]`, and the POSIX `-n nlines` and
//! `-c nbytes`.  `+number` counts from the start, `-number` from the end;
//! `l` is lines (the default), `b` 1 KiB blocks and `c` bytes.  `-r`
//! prints the selected lines in reverse and `-f` follows a growing file.

use std::io::{BufRead, Write};
use std::time::Duration;

use crate::text;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Lines,
    Blocks,
    Bytes,
}

#[derive(Clone, Copy)]
struct Amount {
    from_end: bool,
    count: usize,
    unit: Unit,
}

impl Default for Amount {
    fn default() -> Amount {
        Amount { from_end: true, count: 10, unit: Unit::Lines }
    }
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (amount, reverse, follow, files) = match parse(args, err) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if files.len() > 1 {
        let _ = writeln!(err, "usage: tail [±number[lbc][rf]] [file]");
        return 2;
    }
    let name = files.first().map_or("-", String::as_str);
    let input = match text::read_source(name, stdin) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = writeln!(err, "tail: can't open {name}: {error}");
            return 2;
        }
    };
    let count = match amount.unit {
        Unit::Blocks => amount.count.saturating_mul(1024),
        _ => amount.count,
    };
    let printed = match amount.unit {
        Unit::Bytes | Unit::Blocks => {
            let start = if amount.from_end {
                input.len().saturating_sub(count)
            } else {
                input.len().min(count)
            };
            if out.write_all(&input[start..]).is_err() {
                return 1;
            }
            input.len()
        }
        Unit::Lines => {
            let lines = text::lines(&input);
            let selected: Vec<&Vec<u8>> = if amount.from_end {
                lines.iter().skip(lines.len().saturating_sub(count)).collect()
            } else if count == 0 {
                lines.iter().collect()
            } else {
                lines.iter().skip(count.saturating_sub(1)).collect()
            };
            let selected: Vec<&Vec<u8>> =
                if reverse { selected.into_iter().rev().collect() } else { selected };
            for line in selected {
                if text::write_line(out, line).is_err() {
                    return 1;
                }
            }
            input.len()
        }
    };
    if follow && name != "-" {
        let mut offset = printed;
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let bytes = match std::fs::read(name) {
                Ok(bytes) => bytes,
                Err(_) => return 0,
            };
            if bytes.len() > offset {
                if out.write_all(&bytes[offset..]).is_err() {
                    return 1;
                }
                offset = bytes.len();
            }
        }
    }
    0
}

fn parse(args: &[String], err: &mut dyn Write) -> Result<(Amount, bool, bool, Vec<String>), i32> {
    let mut amount = Amount::default();
    let mut reverse = false;
    let mut follow = false;
    let mut files = Vec::new();
    let mut index = 0;
    let mut options = true;
    while index < args.len() {
        let argument = &args[index];
        if options && argument == "--" {
            options = false;
        } else if options && is_amount(argument) {
            match parse_amount(argument) {
                Some(parsed) => amount = parsed,
                None => {
                    let _ = writeln!(err, "tail: bad number {argument}");
                    return Err(2);
                }
            }
        } else if options && argument.starts_with('-') && argument != "-" {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut at = 0;
            while at < letters.len() {
                match letters[at] {
                    'r' => reverse = true,
                    'f' => follow = true,
                    'n' | 'c' => {
                        let letter = letters[at];
                        let attached: String = letters[at + 1..].iter().collect();
                        let value = if attached.is_empty() {
                            index += 1;
                            match args.get(index) {
                                Some(value) => value.clone(),
                                None => {
                                    let _ = writeln!(
                                        err,
                                        "tail: option -{letter} requires an argument"
                                    );
                                    return Err(2);
                                }
                            }
                        } else {
                            attached
                        };
                        let (from_end, digits) = match value.strip_prefix('+') {
                            Some(digits) => (false, digits),
                            None => (true, value.as_str()),
                        };
                        let count = match digits.parse() {
                            Ok(count) => count,
                            Err(_) => {
                                let _ = writeln!(err, "tail: bad count {value}");
                                return Err(2);
                            }
                        };
                        amount = Amount {
                            from_end,
                            count,
                            unit: if letter == 'n' { Unit::Lines } else { Unit::Bytes },
                        };
                        break;
                    }
                    other => {
                        let _ = writeln!(err, "tail: unknown option -{other}");
                        return Err(2);
                    }
                }
                at += 1;
            }
        } else {
            files.push(argument.clone());
        }
        index += 1;
    }
    Ok((amount, reverse, follow, files))
}

fn is_amount(argument: &str) -> bool {
    let rest = match argument.as_bytes().first() {
        Some(b'+') | Some(b'-') => &argument[1..],
        _ => return false,
    };
    !rest.is_empty()
        && rest.chars().next().is_some_and(|ch| ch.is_ascii_digit())
        && rest.chars().all(|ch| ch.is_ascii_digit() || matches!(ch, 'l' | 'b' | 'c'))
}

fn parse_amount(argument: &str) -> Option<Amount> {
    let from_end = argument.starts_with('-');
    let rest = &argument[1..];
    let (digits, unit) = match rest.chars().last() {
        Some('l') => (&rest[..rest.len() - 1], Unit::Lines),
        Some('b') => (&rest[..rest.len() - 1], Unit::Blocks),
        Some('c') => (&rest[..rest.len() - 1], Unit::Bytes),
        _ => (rest, Unit::Lines),
    };
    Some(Amount { from_end, count: digits.parse().ok()?, unit })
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
    fn last_ten_lines_and_plain_numbers() {
        let input = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";
        assert_eq!(run_it(&[], input).1, "3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n");
        assert_eq!(run_it(&["-3"], input).1, "10\n11\n12\n");
        assert_eq!(run_it(&["+10"], input).1, "10\n11\n12\n");
        assert_eq!(run_it(&["-2c"], b"abcdef").1, "ef");
        assert_eq!(run_it(&["+2c"], b"abcdef").1, "cdef");
        assert_eq!(run_it(&["-1b"], &vec![b'x'; 2050]).1.len(), 1024);
    }

    #[test]
    fn posix_counts_and_reverse() {
        let input = b"a\nb\nc\nd\n";
        assert_eq!(run_it(&["-n", "2"], input).1, "c\nd\n");
        assert_eq!(run_it(&["-c", "3"], input).1, "\nd\n");
        assert_eq!(run_it(&["-r", "-2"], input).1, "d\nc\n");
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = text::scratch("tail");
        let missing = dir.join("missing");
        assert_eq!(run_it(&[missing.to_str().unwrap()], b"").0, 2);
        text::remove_scratch(&dir);
    }
}
