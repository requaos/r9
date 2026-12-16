//! `tr` — translate characters (`tr(1)`).
//!
//! `tr [-cds] string1 [string2]`: `-c` complements the first set, `-d`
//! deletes its characters, `-s` squeezes runs of the second set.  Ranges
//! (`a-z`), octal (`\101`) and hex (`\x41`) escapes are Plan 9's.

use std::collections::HashSet;
use std::io::{BufRead, Write};

#[derive(Default)]
struct Flags {
    complement: bool,
    delete: bool,
    squeeze: bool,
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (flags, operands) = match parse(args, err) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let from: Vec<char> = match parse_set(operands.first().map_or("", String::as_str)) {
        Ok(set) => set,
        Err(error) => {
            let _ = writeln!(err, "tr: {error}");
            return 2;
        }
    };
    let to: Vec<char> = if let Some(second) = operands.get(1) {
        match parse_set(second) {
            Ok(set) => set,
            Err(error) => {
                let _ = writeln!(err, "tr: {error}");
                return 2;
            }
        }
    } else {
        Vec::new()
    };
    let mapping = if flags.delete {
        Mapping::delete(&from, &to, flags.complement)
    } else if flags.complement {
        Mapping::complement(&from, &to)
    } else {
        Mapping::translate(&from, &to)
    };
    let mapping = match mapping {
        Ok(mapping) => mapping,
        Err(error) => {
            let _ = writeln!(err, "tr: {error}");
            return 2;
        }
    };
    match stream(stdin, out, &mapping, flags.squeeze) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "tr: {error}");
            1
        }
    }
}

/// Translate each read as it comes and write it before the next read, as
/// tr.c's `readrune` flushes; a rune split across reads waits for its tail.
fn stream(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    mapping: &Mapping,
    squeeze: bool,
) -> std::io::Result<()> {
    let mut pending: Vec<u8> = Vec::new();
    let mut previous = None;
    let mut text = String::new();
    loop {
        let available = input.fill_buf()?;
        let end = available.is_empty();
        pending.extend_from_slice(available);
        let taken = available.len();
        input.consume(taken);
        let complete = match std::str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            Err(error) if error.error_len().is_none() && !end => error.valid_up_to(),
            Err(_) => pending.len(),
        };
        text.clear();
        mapping.apply(
            &String::from_utf8_lossy(&pending[..complete]),
            squeeze,
            &mut previous,
            &mut text,
        );
        pending.drain(..complete);
        out.write_all(text.as_bytes())?;
        out.flush()?;
        if end {
            return Ok(());
        }
    }
}

fn parse(args: &[String], err: &mut dyn Write) -> Result<(Flags, Vec<String>), i32> {
    let mut flags = Flags::default();
    let mut operands = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'c' => flags.complement = true,
                    'd' => flags.delete = true,
                    's' => flags.squeeze = true,
                    other => {
                        let _ = writeln!(err, "tr: unknown option -{other}");
                        return Err(2);
                    }
                }
            }
        } else {
            operands.push(argument.clone());
        }
    }
    if flags.delete {
        if operands.is_empty() || operands.len() > 2 || (flags.squeeze && operands.len() != 2) {
            let _ = writeln!(err, "usage: tr [-cds] string1 [string2]");
            return Err(2);
        }
    } else if operands.len() != 2 {
        let _ = writeln!(err, "usage: tr [-cds] string1 [string2]");
        return Err(2);
    }
    Ok((flags, operands))
}

fn parse_set(text: &str) -> Result<Vec<char>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let start = set_char(&chars, &mut at)?;
        out.push(start);
        if chars.get(at) == Some(&'-') && chars.get(at + 1).is_some() {
            at += 1;
            let end = set_char(&chars, &mut at)?;
            if start < end {
                for code in (start as u32 + 1)..=(end as u32) {
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn set_char(chars: &[char], at: &mut usize) -> Result<char, String> {
    let Some(ch) = chars.get(*at).copied() else {
        return Err("missing character".into());
    };
    *at += 1;
    if ch != '\\' {
        return Ok(ch);
    }
    let Some(escaped) = chars.get(*at).copied() else {
        return Ok('\\');
    };
    if ('0'..='7').contains(&escaped) {
        let mut value = 0u32;
        let mut digits = 0;
        while digits < 3
            && let Some(&digit) = chars.get(*at)
            && ('0'..='7').contains(&digit)
        {
            value = value * 8 + (digit as u32 - '0' as u32);
            *at += 1;
            digits += 1;
        }
        return char::from_u32(value).ok_or_else(|| "bad octal escape".into());
    }
    if escaped == 'x' {
        *at += 1;
        let mut value = 0u32;
        let mut digits = 0;
        while digits < 6
            && let Some(&digit) = chars.get(*at)
            && digit.is_ascii_hexdigit()
        {
            value = value * 16 + digit.to_digit(16).expect("hex");
            *at += 1;
            digits += 1;
        }
        if digits == 0 {
            return Err("empty hex escape".into());
        }
        return char::from_u32(value).ok_or_else(|| "bad hex escape".into());
    }
    *at += 1;
    Ok(match escaped {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        other => other,
    })
}

enum Mapping {
    /// A character inside `map` maps through it, any other to `beyond`
    /// (itself when `None`); `targets` are the squeezable results.
    Table {
        map: Vec<char>,
        beyond: Option<char>,
        targets: HashSet<char>,
    },
    Delete {
        set: HashSet<char>,
        squeeze: HashSet<char>,
        complement: bool,
    },
}

impl Mapping {
    fn translate(from: &[char], to: &[char]) -> Result<Mapping, String> {
        if from.is_empty() && !to.is_empty() {
            return Err("empty string1".into());
        }
        let high = from.iter().map(|ch| *ch as u32).max().unwrap_or(0) as usize;
        let mut map = Vec::with_capacity(high + 1);
        for code in 0..=high {
            map.push(char::from_u32(code as u32).unwrap_or('\u{FFFD}'));
        }
        let mut last = None;
        let mut to_at = 0usize;
        let mut targets = HashSet::new();
        for &source in from {
            let target = if to_at < to.len() {
                let target = to[to_at];
                to_at += 1;
                last = Some(target);
                target
            } else {
                last.ok_or("string2 is empty")?
            };
            let index = source as usize;
            if index < map.len() {
                if map[index] != source && map[index] != target {
                    return Err("ambiguous translation".into());
                }
                map[index] = target;
            }
            targets.insert(target);
        }
        Ok(Mapping::Table { map, beyond: None, targets })
    }

    fn complement(from: &[char], to: &[char]) -> Result<Mapping, String> {
        if to.is_empty() {
            return Err("string2 is empty".into());
        }
        let from_set: HashSet<char> = from.iter().copied().collect();
        let high = from.iter().chain(to.iter()).map(|ch| *ch as u32).max().unwrap_or(0) as usize;
        let mut map = vec!['\0'; high + 1];
        let mut to_at = 0usize;
        let mut last = '\0';
        for (code, slot) in map.iter_mut().enumerate() {
            let ch = char::from_u32(code as u32).unwrap_or('\0');
            if !from_set.contains(&ch) {
                if let Some(&target) = to.get(to_at) {
                    last = target;
                    to_at += 1;
                }
                *slot = if last == '\0' { ch } else { last };
            } else {
                *slot = ch;
            }
        }
        if last == '\0' {
            last = *to.last().expect("nonempty");
        }
        let targets: HashSet<char> = to.iter().copied().collect();
        Ok(Mapping::Table { map, beyond: Some(last), targets })
    }

    fn delete(from: &[char], to: &[char], complement: bool) -> Result<Mapping, String> {
        Ok(Mapping::Delete {
            set: from.iter().copied().collect(),
            squeeze: to.iter().copied().collect(),
            complement,
        })
    }

    fn apply(&self, input: &str, squeeze: bool, previous: &mut Option<char>, out: &mut String) {
        for ch in input.chars() {
            let (mapped, squeezable) = match self {
                Mapping::Table { map, beyond, targets } => {
                    let mapped = map.get(ch as usize).copied().unwrap_or(beyond.unwrap_or(ch));
                    (mapped, targets.contains(&mapped))
                }
                Mapping::Delete { set, squeeze, complement } => {
                    if set.contains(&ch) != *complement {
                        *previous = None;
                        continue;
                    }
                    (ch, squeeze.contains(&ch))
                }
            };
            if squeeze && *previous == Some(mapped) && squeezable {
                continue;
            }
            *previous = Some(mapped);
            out.push(mapped);
        }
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
    fn ranges_translate_and_pad() {
        assert_eq!(run_it(&["a-z", "A-Z"], b"hello").1, "HELLO");
        assert_eq!(run_it(&["abc", "xy"], b"abcabc").1, "xyyxyy");
    }

    #[test]
    fn deletes_and_complements() {
        assert_eq!(run_it(&["-d", "0-9"], b"a1b2c3").1, "abc");
        assert_eq!(run_it(&["-d", "-c", "0-9"], b"a1b2c3").1, "123");
        assert_eq!(run_it(&["-d", "-s", "aeiou", " "], b"hello   world").1, "hll wrld");
    }

    #[test]
    fn squeezes_runs() {
        assert_eq!(run_it(&["-s", " ", " "], b"a   b  c").1, "a b c");
        assert_eq!(run_it(&["a-z", "a-z", "-s"], b"aaabbb").1, "ab");
    }

    #[test]
    fn escapes_and_complement_mapping() {
        assert_eq!(run_it(&["\\101", "\\x42"], b"AAA").1, "BBB");
        assert_eq!(run_it(&["\\n", " "], b"a\nb").1, "a b");
        assert_eq!(run_it(&["-c", "a-z", "X"], b"a1b").1, "aXb");
    }

    #[test]
    fn each_read_is_written_before_the_next() {
        let out = crate::text::feed::Shared::default();
        let mut stdin = crate::text::feed::Feed::new(&[b"aa", b"a\xc3", b"\xa9b"], &out);
        let code = run(&args(&["-s", "a", "x"]), &mut stdin, &mut out.clone(), &mut Vec::new());
        assert_eq!(code, 0);
        let seen = stdin.seen.borrow();
        assert_eq!(seen[1], "x");
        assert_eq!(seen[2], "x", "the squeeze carries across reads and the split rune waits");
        assert_eq!(out.text(), "x\u{e9}b");
    }

    #[test]
    fn bad_sets_are_refused() {
        assert_eq!(run_it(&["-d"], b"x").0, 2);
        assert_eq!(run_it(&["a", "bc"], b"x").0, 0);
        assert_eq!(run_it(&["a"], b"x").0, 2);
        assert_eq!(run_it(&["-z", "a", "b"], b"x").0, 2);
    }
}
