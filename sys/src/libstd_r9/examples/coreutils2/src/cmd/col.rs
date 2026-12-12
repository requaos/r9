//! `col` — remove overstrikes and reverse line feeds (`col(1)`).

use std::io::{Read, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            if !argument[1..].chars().all(|letter| "bfx".contains(letter)) {
                let _ = writeln!(err, "usage: col [-bfx]");
                return 2;
            }
        } else {
            let _ = writeln!(err, "usage: col [-bfx]");
            return 2;
        }
    }
    let mut data = Vec::new();
    if let Err(error) = stdin.read_to_end(&mut data) {
        let _ = writeln!(err, "col: {error}");
        return 1;
    }
    let text = String::from_utf8_lossy(&data);
    let mut line: Vec<char> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for character in text.chars() {
        match character {
            '\n' => {
                lines.push(line.iter().collect());
                line.clear();
            }
            '\r' => line.clear(),
            '\u{8}' => {
                line.pop();
            }
            '\u{b}' => {
                // A reverse line feed: the previous line is the one above.
                if let Some(previous) = lines.pop() {
                    line = previous.chars().collect();
                }
            }
            other => line.push(other),
        }
    }
    if !line.is_empty() {
        lines.push(line.iter().collect());
    }
    for line in lines {
        let _ = writeln!(out, "{line}");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overstrikes_keep_the_last_character() {
        let mut input = std::io::Cursor::new(b"A\x08A B\x08_\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "A _\n");
    }

    #[test]
    fn a_carriage_return_rewrites_the_line() {
        let mut input = std::io::Cursor::new(b"old\rnew\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "new\n");
        assert_eq!(run(&["-z".into()], &mut std::io::empty(), &mut Vec::new(), &mut Vec::new()), 2);
    }
}
