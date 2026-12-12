//! `sort` — sort and merge lines (`sort(1)`).
//!
//! The default key is the whole line, compared lexicographically by
//! rune.  `-r` reverses; `-n` compares numbers; `-M` months; `-f` folds
//! case; `-b` ignores leading blanks; `-d` keeps only letters, digits and
//! blanks; `-i` keeps printable ASCII.  `-k` names fields and character
//! offsets, `-t` names the field separator, `-u` drops equal keys, `-c`
//! checks an order and `-o` writes the answer to a file.

use std::io::{BufRead, Write};

use crate::text;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct KeyFlags {
    blank: bool,
    directory: bool,
    fold: bool,
    ignore: bool,
    numeric: bool,
    month: bool,
    reverse: bool,
}

impl KeyFlags {
    fn any(self) -> bool {
        self.blank
            || self.directory
            || self.fold
            || self.ignore
            || self.numeric
            || self.month
            || self.reverse
    }

    fn merge(self, other: KeyFlags) -> KeyFlags {
        KeyFlags {
            blank: self.blank || other.blank,
            directory: self.directory || other.directory,
            fold: self.fold || other.fold,
            ignore: self.ignore || other.ignore,
            numeric: self.numeric || other.numeric,
            month: self.month || other.month,
            reverse: self.reverse || other.reverse,
        }
    }
}

#[derive(Clone)]
struct Key {
    start_field: usize,
    start_char: usize,
    end_field: Option<usize>,
    end_char: usize,
    flags: Option<KeyFlags>,
}

#[derive(Default)]
struct Options {
    reverse: bool,
    unique: bool,
    check: bool,
    flags: KeyFlags,
    separator: Option<char>,
    keys: Vec<Key>,
    output: Option<String>,
    files: Vec<String>,
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let options = match parse(args, err) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let mut input = Vec::new();
    if options.files.is_empty() {
        match text::read_source("-", stdin) {
            Ok(bytes) => input = bytes,
            Err(error) => {
                let _ = writeln!(err, "sort: stdin: {error}");
                return 2;
            }
        }
    } else {
        for name in &options.files {
            match text::read_source(name, stdin) {
                Ok(mut bytes) => input.append(&mut bytes),
                Err(error) => {
                    let _ = writeln!(err, "sort: can't open {name}: {error}");
                    return 2;
                }
            }
        }
    }
    let mut lines = text::lines(&input);
    let compare = |a: &Vec<u8>, b: &Vec<u8>| compare_lines(a, b, &options);
    if options.check {
        for index in 1..lines.len() {
            if compare(&lines[index - 1], &lines[index]) == std::cmp::Ordering::Greater {
                let _ = writeln!(
                    err,
                    "sort: -c: disorder at line {}: {}",
                    index + 1,
                    String::from_utf8_lossy(&lines[index])
                );
                return 1;
            }
        }
        return 0;
    }
    lines.sort_by(compare);
    if options.unique {
        lines.dedup_by(|a, b| compare(a, b) == std::cmp::Ordering::Equal);
    }
    let mut bytes = Vec::new();
    text::write_lines(&mut bytes, &lines).expect("a Vec write");
    if let Some(path) = &options.output {
        if let Err(error) = std::fs::write(path, &bytes) {
            let _ = writeln!(err, "sort: can't write {path}: {error}");
            return 2;
        }
    } else if out.write_all(&bytes).is_err() {
        return 1;
    }
    0
}

fn parse(args: &[String], err: &mut dyn Write) -> Result<Options, i32> {
    let mut options = Options::default();
    let mut index = 0;
    let mut positional = false;
    while index < args.len() {
        let argument = &args[index];
        if positional || !argument.starts_with('-') || argument == "-" {
            options.files.push(argument.clone());
        } else if argument == "--" {
            positional = true;
        } else {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut at = 0;
            while at < letters.len() {
                let letter = letters[at];
                match letter {
                    'r' => {
                        options.reverse = true;
                        options.flags.reverse = true;
                    }
                    'u' => options.unique = true,
                    'c' => options.check = true,
                    'M' => options.flags.month = true,
                    'b' => options.flags.blank = true,
                    'd' => options.flags.directory = true,
                    'f' => options.flags.fold = true,
                    'i' => options.flags.ignore = true,
                    'n' => options.flags.numeric = true,
                    'm' => {}
                    't' | 'k' | 'o' | 'T' => {
                        let attached: String = letters[at + 1..].iter().collect();
                        let value = if attached.is_empty() {
                            index += 1;
                            match args.get(index) {
                                Some(value) => value.clone(),
                                None => {
                                    let _ = writeln!(
                                        err,
                                        "sort: option -{letter} requires an argument"
                                    );
                                    return Err(2);
                                }
                            }
                        } else {
                            attached
                        };
                        match letter {
                            't' => {
                                options.separator = parse_separator(&value);
                                if options.separator.is_none() {
                                    let _ = writeln!(err, "sort: bad separator {value}");
                                    return Err(2);
                                }
                            }
                            'k' => match parse_key(&value) {
                                Some(key) => options.keys.push(key),
                                None => {
                                    let _ = writeln!(err, "sort: bad key {value}");
                                    return Err(2);
                                }
                            },
                            'o' => options.output = Some(value),
                            'T' => {}
                            _ => unreachable!(),
                        }
                        break;
                    }
                    other => {
                        let _ = writeln!(err, "sort: unknown option -{other}");
                        return Err(2);
                    }
                }
                at += 1;
            }
        }
        index += 1;
    }
    Ok(options)
}

fn parse_separator(value: &str) -> Option<char> {
    match value {
        "\\t" => Some('\t'),
        "\\0" => Some('\0'),
        _ => value.chars().next().filter(|_| value.chars().count() == 1),
    }
}

fn parse_key(value: &str) -> Option<Key> {
    let (start, end) = match value.split_once(',') {
        Some((start, end)) => (start, Some(end)),
        None => (value, None),
    };
    let (start_field, start_char, mut flags) = parse_position(start)?;
    let (end_field, end_char) = match end {
        Some(end) => {
            let (field, character, more) = parse_position(end)?;
            flags = flags.merge(more);
            (field, character)
        }
        None => (start_field, usize::MAX),
    };
    Some(Key {
        start_field,
        start_char,
        end_field: Some(end_field),
        end_char,
        flags: flags.any().then_some(flags),
    })
}

fn parse_position(text: &str) -> Option<(usize, usize, KeyFlags)> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let mut field = 0usize;
    while at < chars.len() && chars[at].is_ascii_digit() {
        field = field * 10 + (chars[at] as usize - '0' as usize);
        at += 1;
    }
    if field == 0 {
        return None;
    }
    let mut character = 0usize;
    if chars.get(at) == Some(&'.') {
        at += 1;
        while at < chars.len() && chars[at].is_ascii_digit() {
            character = character * 10 + (chars[at] as usize - '0' as usize);
            at += 1;
        }
    }
    let mut flags = KeyFlags::default();
    for &letter in &chars[at..] {
        match letter {
            'b' => flags.blank = true,
            'd' => flags.directory = true,
            'f' => flags.fold = true,
            'i' => flags.ignore = true,
            'n' => flags.numeric = true,
            'M' => flags.month = true,
            'r' => flags.reverse = true,
            _ => return None,
        }
    }
    Some((field, character, flags))
}

fn compare_lines(a: &[u8], b: &[u8], options: &Options) -> std::cmp::Ordering {
    if options.keys.is_empty() {
        return compare_key(
            &String::from_utf8_lossy(a),
            &String::from_utf8_lossy(b),
            options.flags,
            options.reverse,
        );
    }
    for key in &options.keys {
        let flags = key.flags.unwrap_or(options.flags);
        let left = key_text(&String::from_utf8_lossy(a), key, options.separator);
        let right = key_text(&String::from_utf8_lossy(b), key, options.separator);
        let ordering = compare_key(&left, &right, flags, options.reverse || flags.reverse);
        if ordering != std::cmp::Ordering::Equal {
            return ordering;
        }
    }
    std::cmp::Ordering::Equal
}

fn compare_key(left: &str, right: &str, flags: KeyFlags, reverse: bool) -> std::cmp::Ordering {
    let mut left = left.to_string();
    let mut right = right.to_string();
    if flags.blank {
        left = left.trim_start_matches([' ', '\t']).to_string();
        right = right.trim_start_matches([' ', '\t']).to_string();
    }
    if flags.directory {
        left.retain(|ch| ch.is_alphanumeric() || ch == ' ' || ch == '\t');
        right.retain(|ch| ch.is_alphanumeric() || ch == ' ' || ch == '\t');
    }
    if flags.ignore {
        left.retain(|ch| (' '..='~').contains(&ch));
        right.retain(|ch| (' '..='~').contains(&ch));
    }
    if flags.fold {
        left = left.to_lowercase();
        right = right.to_lowercase();
    }
    let ordering = if flags.month {
        month(&left).cmp(&month(&right))
    } else if flags.numeric {
        number(&left).partial_cmp(&number(&right)).unwrap_or(std::cmp::Ordering::Equal)
    } else {
        left.cmp(&right)
    };
    if reverse { ordering.reverse() } else { ordering }
}

fn key_text(line: &str, key: &Key, separator: Option<char>) -> String {
    let fields: Vec<&str> = match separator {
        Some(separator) => line.split(separator).collect(),
        None => line.split([' ', '\t']).filter(|field| !field.is_empty()).collect(),
    };
    let start = key.start_field.saturating_sub(1);
    let Some(first) = fields.get(start) else {
        return String::new();
    };
    let mut text = first.chars().skip(key.start_char).collect::<String>();
    let end = key.end_field.unwrap_or(key.start_field);
    if end > key.start_field {
        for field in fields.iter().take(end).skip(key.start_field) {
            text.push(' ');
            text.push_str(field);
        }
    } else if key.end_char != usize::MAX {
        text = first
            .chars()
            .skip(key.start_char)
            .take(key.end_char.saturating_sub(key.start_char) + 1)
            .collect();
    }
    text
}

fn number(text: &str) -> f64 {
    let text = text.trim_start();
    let bytes = text.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        end = 1;
    }
    let mut digits = false;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
        digits = true;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
            digits = true;
        }
    }
    if digits && end < bytes.len() && (bytes[end] == b'e' || bytes[end] == b'E') {
        let mut exponent = end + 1;
        if exponent < bytes.len() && (bytes[exponent] == b'+' || bytes[exponent] == b'-') {
            exponent += 1;
        }
        let mut exponent_digits = exponent;
        while exponent_digits < bytes.len() && bytes[exponent_digits].is_ascii_digit() {
            exponent_digits += 1;
        }
        if exponent_digits > exponent {
            end = exponent_digits;
        }
    }
    text[..end].parse().unwrap_or(0.0)
}

fn month(text: &str) -> u8 {
    let letters: String =
        text.trim_start().chars().filter(|ch| !ch.is_whitespace()).take(3).collect();
    match letters.to_uppercase().as_str() {
        "JAN" => 1,
        "FEB" => 2,
        "MAR" => 3,
        "APR" => 4,
        "MAY" => 5,
        "JUN" => 6,
        "JUL" => 7,
        "AUG" => 8,
        "SEP" => 9,
        "OCT" => 10,
        "NOV" => 11,
        "DEC" => 12,
        _ => 0,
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
    fn sorts_lexicographically_and_reverses() {
        assert_eq!(run_it(&[], b"c\na\nb\n"), (0, "a\nb\nc\n".into()));
        assert_eq!(run_it(&["-r"], b"c\na\nb\n"), (0, "c\nb\na\n".into()));
        assert_eq!(run_it(&["-f"], b"B\na\nC\n"), (0, "a\nB\nC\n".into()));
    }

    #[test]
    fn numeric_and_month_keys() {
        assert_eq!(run_it(&["-n"], b"10\n2\n1\n"), (0, "1\n2\n10\n".into()));
        assert_eq!(run_it(&["-M"], b"DEC\nJAN\nFEB\n"), (0, "JAN\nFEB\nDEC\n".into()));
    }

    #[test]
    fn unique_drops_equal_keys() {
        assert_eq!(run_it(&["-u"], b"a\na\nb\n"), (0, "a\nb\n".into()));
        assert_eq!(run_it(&["-u", "-f"], b"A\na\nB\n"), (0, "A\nB\n".into()));
        assert_eq!(run_it(&["-u", "-k", "2"], b"x 1\ny 1\nz 2\n"), (0, "x 1\nz 2\n".into()));
    }

    #[test]
    fn fields_and_separators() {
        let input = b"b 2\na 3\nc 1\n";
        assert_eq!(run_it(&["-k", "2n"], input), (0, "c 1\nb 2\na 3\n".into()));
        let input = b"b:2\na:3\nc:1\n";
        assert_eq!(run_it(&["-t", ":", "-k", "2n"], input), (0, "c:1\nb:2\na:3\n".into()));
        assert_eq!(run_it(&["-k", "1.1,1.1"], b"ba\nab\n"), (0, "ba\nab\n".into()));
    }

    #[test]
    fn check_reports_disorder_and_o_writes() {
        let (code, _) = run_it(&["-c"], b"a\nb\n");
        assert_eq!(code, 0);
        let (code, err) = {
            let mut stdin = std::io::Cursor::new(b"b\na\n".to_vec());
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run(&args(&["-c"]), &mut stdin, &mut out, &mut err);
            (code, String::from_utf8_lossy(&err).into_owned())
        };
        assert_eq!(code, 1);
        assert!(err.contains("disorder"), "{err}");
        let dir = text::scratch("sort-o");
        let path = dir.join("out");
        let mut stdin = std::io::Cursor::new(b"b\na\n".to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(&["-o", path.to_str().unwrap()]), &mut stdin, &mut out, &mut err);
        assert_eq!(code, 0);
        assert_eq!(std::fs::read(&path).unwrap(), b"a\nb\n");
        text::remove_scratch(&dir);
    }
}
