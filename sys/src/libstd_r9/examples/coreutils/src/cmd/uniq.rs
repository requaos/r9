//! `uniq` — report repeated adjacent lines (`uniq(1)`).
//!
//! `-u` prints only uniques, `-d` only duplicates, `-c` prefixes a count
//! and a tab and implies both.  `-num` skips fields, `+num` characters.

use std::io::{BufRead, Write};

use crate::text;

#[derive(Default)]
struct Flags {
    unique: bool,
    duplicate: bool,
    count: bool,
    fields: usize,
    chars: usize,
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (flags, files) = match parse(args, err) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if files.len() > 1 {
        let _ = writeln!(err, "usage: uniq [-udc] [-num] [+num] [file]");
        return 2;
    }
    let name = files.first().map_or("-", String::as_str);
    let mut input = match text::open_input(name, stdin) {
        Ok(input) => input,
        Err(error) => {
            let _ = writeln!(err, "uniq: can't open {name}: {error}");
            return 2;
        }
    };
    let mut held: Option<(Vec<u8>, Vec<u8>)> = None;
    let mut count = 0usize;
    let mut line = Vec::new();
    loop {
        let next = match text::next_line(&mut input, &mut line) {
            Ok(next) => next,
            Err(error) => {
                let _ = writeln!(err, "uniq: read error: {error}");
                return 1;
            }
        };
        let key = next.map(|_| uniq_key(&line, &flags));
        if let (Some((_, held_key)), Some(key)) = (&held, &key)
            && held_key == key
        {
            count += 1;
            continue;
        }
        if let Some((held_line, _)) = held.take()
            && show(&flags, count, &held_line, out).is_err()
        {
            return 1;
        }
        match key {
            Some(key) => {
                held = Some((line.clone(), key));
                count = 1;
            }
            None => return 0,
        }
    }
}

/// Write one run's line as the flags ask, as soon as the run ends.
fn show(flags: &Flags, count: usize, line: &[u8], out: &mut dyn Write) -> std::io::Result<()> {
    let wanted = if flags.count {
        true
    } else if flags.unique && !flags.duplicate {
        count == 1
    } else if flags.duplicate && !flags.unique {
        count > 1
    } else {
        true
    };
    if !wanted {
        return Ok(());
    }
    if flags.count {
        write!(out, "{count}\t")?;
    }
    text::write_line(out, line)
}

fn parse(args: &[String], err: &mut dyn Write) -> Result<(Flags, Vec<String>), i32> {
    let mut flags = Flags::default();
    let mut files = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            let rest = &argument[1..];
            if rest.chars().all(|ch| ch.is_ascii_digit()) {
                flags.fields = rest.parse().unwrap_or(0);
                continue;
            }
            for letter in rest.chars() {
                match letter {
                    'u' => flags.unique = true,
                    'd' => flags.duplicate = true,
                    'c' => flags.count = true,
                    other => {
                        let _ = writeln!(err, "uniq: unknown option -{other}");
                        return Err(2);
                    }
                }
            }
        } else if options && let Some(digits) = argument.strip_prefix('+') {
            match digits.parse() {
                Ok(chars) => flags.chars = chars,
                Err(_) => {
                    let _ = writeln!(err, "uniq: bad character count {digits}");
                    return Err(2);
                }
            }
        } else {
            files.push(argument.clone());
        }
    }
    Ok((flags, files))
}

fn uniq_key(line: &[u8], flags: &Flags) -> Vec<u8> {
    let mut at = 0usize;
    let mut skipped = 0usize;
    while skipped < flags.fields && at < line.len() {
        while at < line.len() && (line[at] == b' ' || line[at] == b'\t') {
            at += 1;
        }
        while at < line.len() && line[at] != b' ' && line[at] != b'\t' {
            at += 1;
        }
        skipped += 1;
    }
    let mut chars = 0usize;
    while chars < flags.chars && at < line.len() {
        let width = utf8_width(line[at]);
        at = (at + width).min(line.len());
        chars += 1;
    }
    line[at..].to_vec()
}

fn utf8_width(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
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
    fn removes_only_adjacent_repeats() {
        assert_eq!(run_it(&[], b"a\na\nb\na\n"), (0, "a\nb\na\n".into()));
    }

    #[test]
    fn unique_duplicate_and_count() {
        let input = b"a\na\nb\nc\nc\nc\n";
        assert_eq!(run_it(&["-u"], input), (0, "b\n".into()));
        assert_eq!(run_it(&["-d"], input), (0, "a\nc\n".into()));
        assert_eq!(run_it(&["-c"], input), (0, "2\ta\n1\tb\n3\tc\n".into()));
    }

    #[test]
    fn fields_and_characters_are_skipped() {
        let input = b"x 1 a\ny 1 a\nz 2 b\n";
        assert_eq!(run_it(&["-1"], input), (0, "x 1 a\nz 2 b\n".into()));
        assert_eq!(run_it(&["-f", "1"], input).1, String::new(), "-f is not a uniq flag");
        assert_eq!(run_it(&["+2"], b"xxa\nxxa\n"), (0, "xxa\n".into()));
    }

    #[test]
    fn a_run_is_written_when_the_next_line_differs() {
        let out = text::feed::Shared::default();
        let mut stdin = text::feed::Feed::new(&[b"a\n", b"a\n", b"b\n", b"c\n"], &out);
        assert_eq!(run(&args(&[]), &mut stdin, &mut out.clone(), &mut Vec::new()), 0);
        let seen = stdin.seen.borrow();
        assert_eq!(seen[3], "a\n", "the run of a ends at b");
        assert_eq!(out.text(), "a\nb\nc\n");
    }

    #[test]
    fn usage_refuses_two_files() {
        assert_eq!(run_it(&["a", "b"], b"").0, 2);
        assert_eq!(run_it(&["-z"], b"").0, 2);
    }
}
