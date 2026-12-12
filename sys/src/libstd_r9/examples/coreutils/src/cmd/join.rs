//! `join` — join two sorted files on a field (`join(1)`).

use std::io::Write;

#[derive(Clone, Copy)]
struct Options {
    separator: Option<char>,
    field1: usize,
    field2: usize,
    all1: bool,
    all2: bool,
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut options = Options { separator: None, field1: 1, field2: 1, all1: false, all2: false };
    let mut output: Option<String> = None;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-t" => {
                index += 1;
                match args.get(index).and_then(|value| value.chars().next()) {
                    Some(separator) => options.separator = Some(separator),
                    None => {
                        let _ = writeln!(
                            err,
                            "usage: join [-a1] [-a2] [-j1 n] [-j2 n] [-t c] file1 file2"
                        );
                        return 2;
                    }
                }
            }
            "-1" | "-j1" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) if value > 0 => options.field1 = value,
                    _ => return 2,
                }
            }
            "-2" | "-j2" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) if value > 0 => options.field2 = value,
                    _ => return 2,
                }
            }
            "-a1" => options.all1 = true,
            "-a2" => options.all2 = true,
            "-a" => {
                index += 1;
                match args.get(index).map(String::as_str) {
                    Some("1") => options.all1 = true,
                    Some("2") => options.all2 = true,
                    _ => return 2,
                }
            }
            "-o" => {
                index += 1;
                match args.get(index) {
                    Some(value) => output = Some(value.clone()),
                    None => return 2,
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: join [-a1] [-a2] [-j1 n] [-j2 n] [-t c] file1 file2");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    if names.len() != 2 {
        let _ = writeln!(err, "usage: join [-a1] [-a2] [-j1 n] [-j2 n] [-t c] file1 file2");
        return 2;
    }
    let mut files = Vec::new();
    for name in &names {
        match std::fs::read(name) {
            Ok(bytes) => files.push(parse(&bytes, options.separator)),
            Err(error) => {
                let _ = writeln!(err, "join: {name}: {error}");
                return 1;
            }
        }
    }
    join(&files[0], &files[1], options, output.as_deref(), out);
    0
}

fn parse(data: &[u8], separator: Option<char>) -> Vec<Vec<String>> {
    crate::text::lines_text(data)
        .into_iter()
        .filter(|line| !line.is_empty())
        .map(|line| match separator {
            Some(separator) => line.split(separator).map(str::to_string).collect(),
            None => line.split_whitespace().map(str::to_string).collect(),
        })
        .collect()
}

fn key(fields: &[String], number: usize) -> &str {
    fields.get(number - 1).map(String::as_str).unwrap_or("")
}

fn join(
    left: &[Vec<String>],
    right: &[Vec<String>],
    options: Options,
    output: Option<&str>,
    out: &mut dyn Write,
) {
    let selection = output.map(selection);
    let (mut i, mut j) = (0, 0);
    while i < left.len() || j < right.len() {
        let order = match (left.get(i), right.get(j)) {
            (Some(left), Some(right)) => key(left, options.field1).cmp(key(right, options.field2)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => break,
        };
        match order {
            std::cmp::Ordering::Less => {
                if options.all1 {
                    emit(left.get(i).expect("left"), None, &options, selection.as_ref(), out);
                }
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                if options.all2 {
                    emit(right.get(j).expect("right"), None, &options, selection.as_ref(), out);
                }
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                emit(
                    left.get(i).expect("left"),
                    Some(right.get(j).expect("right")),
                    &options,
                    selection.as_ref(),
                    out,
                );
                i += 1;
                j += 1;
            }
        }
    }
}

fn selection(spec: &str) -> Vec<Selection> {
    spec.split(',')
        .filter_map(|piece| {
            let piece = piece.trim();
            if piece == "0" {
                return Some(Selection::Key);
            }
            let (file, field) = piece.split_once('.')?;
            Some(Selection::Field(file.parse().ok()?, field.parse().ok()?))
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Selection {
    Key,
    Field(usize, usize),
}

fn emit(
    left: &[String],
    right: Option<&[String]>,
    options: &Options,
    selection: Option<&Vec<Selection>>,
    out: &mut dyn Write,
) {
    let key = key(left, options.field1);
    let mut fields: Vec<String> = Vec::new();
    match selection {
        Some(selection) => {
            for choice in selection {
                let field = match *choice {
                    Selection::Key => Some(key.to_string()),
                    Selection::Field(1, number) => left.get(number - 1).cloned(),
                    Selection::Field(2, number) => {
                        right.and_then(|right| right.get(number - 1).cloned())
                    }
                    Selection::Field(_, _) => None,
                };
                fields.push(field.unwrap_or_default());
            }
        }
        None => {
            fields.push(key.to_string());
            for (index, field) in left.iter().enumerate() {
                if index + 1 != options.field1 {
                    fields.push(field.clone());
                }
            }
            if let Some(right) = right {
                for (index, field) in right.iter().enumerate() {
                    if index + 1 != options.field2 {
                        fields.push(field.clone());
                    }
                }
            }
        }
    }
    let _ = writeln!(out, "{}", fields.join(" "));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_are_joined_in_order() {
        let dir = crate::text::scratch("join");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"a 1\nb 2\n").unwrap();
        std::fs::write(&two, b"a x\nb y\n").unwrap();
        let mut out = Vec::new();
        let args = [one.to_string_lossy().into_owned(), two.to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "a 1 x\nb 2 y\n");
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn unpaired_lines_need_a_flag() {
        let dir = crate::text::scratch("join-a");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"a 1\nc 3\n").unwrap();
        std::fs::write(&two, b"a x\nb y\n").unwrap();
        let mut out = Vec::new();
        let args = [
            "-a1".into(),
            "-a2".into(),
            one.to_string_lossy().into_owned(),
            two.to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("c 3"));
        assert!(text.contains("b y"));
        crate::text::remove_scratch(&dir);
    }
}
