//! `comm` — three columns of two sorted files (`comm(1)`).

use std::io::Write;

use crate::text;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut suppress = [false; 3];
    let mut names = Vec::new();
    for argument in args {
        match argument.as_str() {
            "-1" => suppress[0] = true,
            "-2" => suppress[1] = true,
            "-3" => suppress[2] = true,
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: comm [-123] file1 file2");
                return 2;
            }
            other => names.push(other.to_string()),
        }
    }
    if names.len() < 2 {
        let _ = writeln!(err, "usage: comm [-123] file1 file2");
        return 2;
    }
    let left = match std::fs::read(&names[0]) {
        Ok(bytes) => text::lines_text(&bytes),
        Err(error) => {
            let _ = writeln!(err, "comm: {}: {error}", names[0]);
            return 1;
        }
    };
    let right = match std::fs::read(&names[1]) {
        Ok(bytes) => text::lines_text(&bytes),
        Err(error) => {
            let _ = writeln!(err, "comm: {}: {error}", names[1]);
            return 1;
        }
    };
    let columns = commute(&left, &right);
    for (column, line) in columns {
        if suppress[column] {
            continue;
        }
        let prefix = (0..column).filter(|index| !suppress[*index]).count();
        let _ = write!(out, "{}", "\t".repeat(prefix));
        let _ = writeln!(out, "{line}");
    }
    0
}

/// The merge: `(0, line)` only left, `(1, line)` only right,
/// `(2, line)` both.
pub fn commute(left: &[String], right: &[String]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        match left[i].cmp(&right[j]) {
            std::cmp::Ordering::Less => {
                out.push((0, left[i].clone()));
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push((1, right[j].clone()));
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push((2, left[i].clone()));
                i += 1;
                j += 1;
            }
        }
    }
    for line in &left[i..] {
        out.push((0, line.clone()));
    }
    for line in &right[j..] {
        out.push((1, line.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_columns_merge() {
        let left = vec!["a".to_string(), "c".to_string(), "d".to_string()];
        let right = vec!["b".to_string(), "c".to_string(), "e".to_string()];
        assert_eq!(
            commute(&left, &right),
            vec![
                (0, "a".into()),
                (1, "b".into()),
                (2, "c".into()),
                (0, "d".into()),
                (1, "e".into()),
            ]
        );
    }

    #[test]
    fn suppression_takes_the_tabs_with_it() {
        let dir = crate::text::scratch("comm");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"a\nc\n").unwrap();
        std::fs::write(&two, b"b\nc\n").unwrap();
        let mut out = Vec::new();
        let args = vec![one.to_string_lossy().into_owned(), two.to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "a\n\tb\n\t\tc\n");
        let mut out = Vec::new();
        let args = vec![
            "-1".to_string(),
            one.to_string_lossy().into_owned(),
            two.to_string_lossy().into_owned(),
        ];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "b\n\tc\n");
        crate::text::remove_scratch(&dir);
    }
}
