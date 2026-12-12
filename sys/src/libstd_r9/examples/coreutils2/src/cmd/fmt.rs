//! `fmt` — fill and wrap paragraphs (`fmt(1)`).

use std::io::{Read, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut width = 70usize;
    let mut extra_indent = 0usize;
    let mut join = true;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-j" => join = false,
            "-i" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) => extra_indent = value,
                    None => {
                        let _ = writeln!(err, "usage: fmt [-j] [-i indent] [-l length] [file...]");
                        return 2;
                    }
                }
            }
            "-l" | "-w" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) if value > 0 => width = value,
                    _ => {
                        let _ = writeln!(err, "usage: fmt [-j] [-i indent] [-l length] [file...]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: fmt [-j] [-i indent] [-l length] [file...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    let mut data = Vec::new();
    if names.is_empty() {
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "fmt: {error}");
            return 1;
        }
    } else {
        for name in &names {
            match std::fs::read(name) {
                Ok(mut bytes) => {
                    data.append(&mut bytes);
                    data.push(b'\n');
                }
                Err(error) => {
                    let _ = writeln!(err, "fmt: can't open {name}: {error}");
                    return 1;
                }
            }
        }
    }
    let text = crate::text::lines_text(&data);
    for paragraph in paragraphs(&text) {
        let indented = paragraph.first().is_some_and(|line| line.starts_with([' ', '\t']));
        if indented {
            for line in paragraph {
                let _ = writeln!(out, "{line}");
            }
            continue;
        }
        if !join {
            for line in paragraph {
                let words: Vec<&str> = line.split_whitespace().collect();
                for wrapped in wrap(&words, width, extra_indent) {
                    let _ = writeln!(out, "{wrapped}");
                }
            }
            continue;
        }
        let words: Vec<&str> = paragraph.iter().flat_map(|line| line.split_whitespace()).collect();
        for wrapped in wrap(&words, width, extra_indent) {
            let _ = writeln!(out, "{wrapped}");
        }
    }
    if text.last().is_some_and(|line| line.is_empty()) {
        // A trailing blank line is kept as one blank line.
        let _ = writeln!(out);
    }
    0
}

fn paragraphs(lines: &[String]) -> Vec<Vec<String>> {
    let mut paragraphs = Vec::new();
    let mut current = Vec::new();
    for line in lines {
        if line.is_empty() {
            if !current.is_empty() {
                paragraphs.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(line.clone());
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }
    paragraphs
}

fn wrap(words: &[&str], width: usize, indent: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = " ".repeat(indent);
    let mut has_word = false;
    for word in words {
        if has_word && line.len() + 1 + word.len() > width {
            lines.push(std::mem::take(&mut line));
            line = " ".repeat(indent);
            has_word = false;
        }
        if has_word {
            line.push(' ');
        }
        line.push_str(word);
        has_word = true;
    }
    if has_word || lines.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_join_and_wrap() {
        let mut input = std::io::Cursor::new(b"one two three\nfour five\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-l".into(), "15".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "one two three\nfour five\n");
        let mut input = std::io::Cursor::new(b"aaa bbb ccc ddd\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-l".into(), "7".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "aaa bbb\nccc ddd\n");
    }

    #[test]
    fn paragraphs_and_indentation() {
        let mut input = std::io::Cursor::new(b"a b\nc\n\n  keep\n  this\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-i".into(), "2".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "  a b c\n  keep\n  this\n");
    }
}
