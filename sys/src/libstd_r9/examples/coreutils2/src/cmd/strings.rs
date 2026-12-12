//! `strings` — printable runs in a binary (`strings(1)`).

use std::io::{Read, Write};

const MIN_SPAN: usize = 6;
const BUFFER: usize = 70;

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut minimum = MIN_SPAN;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-m" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) => minimum = value,
                    None => {
                        let _ = writeln!(err, "usage: strings [-m min] [file...]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: strings [-m min] [file...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    if names.is_empty() {
        let mut data = Vec::new();
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "strings: {error}");
            return 1;
        }
        strings_of(&data, minimum, out);
        return 0;
    }
    let mut failed = false;
    for name in &names {
        let data = match std::fs::read(name) {
            Ok(data) => data,
            Err(error) => {
                let _ = writeln!(err, "strings: {name}: {error}");
                failed = true;
                continue;
            }
        };
        if names.len() > 1 {
            let _ = writeln!(out, "{name}:");
        }
        strings_of(&data, minimum, out);
    }
    if failed { 1 } else { 0 }
}

fn printable(byte: u8) -> bool {
    (0x20..0x7f).contains(&byte) || byte > 0xa0
}

pub fn strings_of(data: &[u8], minimum: usize, out: &mut dyn Write) {
    let mut start = 0;
    let mut run: Vec<u8> = Vec::new();
    for (index, &byte) in data.iter().enumerate() {
        if printable(byte) {
            if run.is_empty() {
                start = index;
            }
            run.push(byte);
        } else {
            emit(&run, start, minimum, out);
            run.clear();
        }
    }
    emit(&run, start, minimum, out);
}

fn emit(run: &[u8], start: usize, minimum: usize, out: &mut dyn Write) {
    if run.len() < minimum {
        return;
    }
    let text = String::from_utf8_lossy(run);
    let mut offset = 0;
    while offset < text.len() {
        let end = (offset + BUFFER - 1).min(text.len());
        let chunk = &text[offset..end];
        if end < text.len() {
            let _ = writeln!(out, "{:8}: {chunk} ...", start + offset);
        } else {
            let _ = writeln!(out, "{:8}: {chunk}", start + offset);
        }
        offset = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_it(data: &[u8], minimum: usize) -> String {
        let mut out = Vec::new();
        strings_of(data, minimum, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn runs_at_the_minimum_and_longer() {
        assert_eq!(run_it(b"\0hello\0", 6), "");
        assert_eq!(run_it(b"\0hello!\0", 6), "       1: hello!\n");
        assert_eq!(run_it(b"ab\0abcdef\0", 6), "       3: abcdef\n");
    }

    #[test]
    fn a_long_run_is_broken_at_seventy() {
        let data = vec![b'x'; 80];
        let text = run_it(&data, 1);
        assert!(text.contains(" ...\n"));
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn a_file_name_heads_its_strings() {
        let dir = crate::text::scratch("strings");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"abcdef").unwrap();
        std::fs::write(&two, b"ghijkl").unwrap();
        let mut out = Vec::new();
        let args = [one.to_str().unwrap().to_string(), two.to_str().unwrap().to_string()];
        assert_eq!(run(&args, &mut std::io::empty(), &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("one:"));
        assert!(text.contains("two:"));
        crate::text::remove_scratch(&dir);
    }
}
