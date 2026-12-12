//! `mc` — columnate words (`mc(1)`).

use std::io::{Read, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut width = 80usize;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument == "-" || argument == "-t" {
            index += 1;
            continue;
        }
        if let Some(value) = argument.strip_prefix('-') {
            if let Ok(value) = value.parse::<usize>() {
                width = if value > 1 { value } else { 80 };
            } else if !value.is_empty() {
                let _ = writeln!(err, "usage: mc [-] [-width] [-t] [file...]");
                return 2;
            }
        } else {
            let _ = writeln!(err, "usage: mc [-] [-width] [-t] [file...]");
            return 2;
        }
        index += 1;
    }
    let mut data = Vec::new();
    if let Err(error) = stdin.read_to_end(&mut data) {
        let _ = writeln!(err, "mc: {error}");
        return 1;
    }
    let text = crate::text::lines_text(&data);
    let words: Vec<String> = text.iter().flat_map(|line| line.split_whitespace()).map(str::to_string).collect();
    for line in columnate(&words, width) {
        let _ = writeln!(out, "{line}");
    }
    0
}

pub fn columnate(words: &[String], width: usize) -> Vec<String> {
    if words.is_empty() {
        return Vec::new();
    }
    let longest = words.iter().map(String::len).max().unwrap_or(0);
    let column_width = longest + 2;
    let columns = (width / column_width).max(1).min(words.len());
    let rows = words.len().div_ceil(columns);
    let mut out = Vec::new();
    for row in 0..rows {
        let mut line = String::new();
        for column in 0..columns {
            let index = column * rows + row;
            if let Some(word) = words.get(index) {
                if column + 1 < columns && words.get((column + 1) * rows + row).is_some() {
                    line.push_str(&format!("{word:<column_width$}"));
                } else {
                    line.push_str(word);
                }
            }
        }
        out.push(line.trim_end().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_fill_down_columns() {
        let words: Vec<String> = ["a", "bb", "ccc", "dddd", "e", "ff"].map(str::to_string).to_vec();
        assert_eq!(columnate(&words, 12), vec!["a     dddd", "bb    e", "ccc   ff"]);
        assert!(columnate(&[], 80).is_empty());
    }

    #[test]
    fn the_command_columnates_its_input() {
        let mut input = std::io::Cursor::new(b"a bb ccc\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-10".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "a    ccc\nbb\n");
    }
}
