//! `idiff` — a line diff of two files (`idiff(1)`).
//!
//! Plan 9's is interactive; this one writes the hunks for a reader (and
//! a test) instead of asking at each one.

use std::io::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Same(usize, usize),
    Remove(usize),
    Add(usize),
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut names = Vec::new();
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            // `-b` and `-w` are accepted: whitespace is compared as is.
            if !matches!(argument.as_str(), "-b" | "-w") {
                let _ = writeln!(err, "usage: idiff [-bw] file1 file2");
                return 2;
            }
        } else {
            names.push(argument.to_string());
        }
    }
    if names.len() != 2 {
        let _ = writeln!(err, "usage: idiff [-bw] file1 file2");
        return 2;
    }
    let mut files = Vec::new();
    for name in &names {
        match std::fs::read(name) {
            Ok(data) => files.push(crate::text::lines_text(&data)),
            Err(error) => {
                let _ = writeln!(err, "idiff: {name}: {error}");
                return 1;
            }
        }
    }
    if files[0] == files[1] {
        return 0;
    }
    let ops = diff(&files[0], &files[1]);
    let _ = writeln!(out, "--- {}\n+++ {}", names[0], names[1]);
    for (start, hunk) in hunks(&ops) {
        let (old_start, old_count, new_start, new_count) = hunk_range(&ops, start, &hunk);
        let _ = writeln!(
            out,
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@"
        );
        for op in &hunk {
            match *op {
                Op::Same(index, _) => {
                    let _ = writeln!(out, " {}", files[0][index]);
                }
                Op::Remove(index) => {
                    let _ = writeln!(out, "-{}", files[0][index]);
                }
                Op::Add(index) => {
                    let _ = writeln!(out, "+{}", files[1][index]);
                }
            }
        }
    }
    1
}

/// A longest common subsequence, line at a time.
pub fn diff(old: &[String], new: &[String]) -> Vec<Op> {
    let mut table = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            table[i][j] = if old[i] == new[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            ops.push(Op::Same(i, j));
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            ops.push(Op::Remove(i));
            i += 1;
        } else {
            ops.push(Op::Add(j));
            j += 1;
        }
    }
    for index in i..old.len() {
        ops.push(Op::Remove(index));
    }
    for index in j..new.len() {
        ops.push(Op::Add(index));
    }
    ops
}

fn hunks(ops: &[Op]) -> Vec<(usize, Vec<Op>)> {
    let mut groups = Vec::new();
    let mut current: Vec<Op> = Vec::new();
    let mut start = 0usize;
    let mut context = 0usize;
    for (index, op) in ops.iter().enumerate() {
        let change = !matches!(op, Op::Same(_, _));
        if change {
            if current.is_empty() {
                start = index;
            }
            context = 0;
            current.push(*op);
        } else if context < 3 {
            if current.is_empty() {
                start = index;
            }
            context += 1;
            current.push(*op);
        } else {
            if current.iter().any(|op| !matches!(op, Op::Same(_, _))) {
                groups.push((start, std::mem::take(&mut current)));
            }
            current.clear();
            context = 1;
            start = index;
            current.push(*op);
        }
    }
    if current.iter().any(|op| !matches!(op, Op::Same(_, _))) {
        groups.push((start, current));
    }
    groups
}

fn hunk_range(ops: &[Op], start: usize, hunk: &[Op]) -> (usize, usize, usize, usize) {
    let mut old_start = 1;
    let mut new_start = 1;
    for op in &ops[..start] {
        match op {
            Op::Same(..) => {
                old_start += 1;
                new_start += 1;
            }
            Op::Remove(_) => old_start += 1,
            Op::Add(_) => new_start += 1,
        }
    }
    let old_count = hunk.iter().filter(|op| !matches!(op, Op::Add(_))).count();
    let new_count = hunk.iter().filter(|op| !matches!(op, Op::Remove(_))).count();
    (old_start, old_count, new_start, new_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    #[test]
    fn a_simple_change_is_removed_then_added() {
        let old = lines("a\nb\nc");
        let new = lines("a\nx\nc");
        assert_eq!(
            diff(&old, &new),
            vec![Op::Same(0, 0), Op::Remove(1), Op::Add(1), Op::Same(2, 2)]
        );
    }

    #[test]
    fn equal_files_are_silent_and_different_ones_report() {
        let dir = crate::text::scratch("idiff");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"a\nb\n").unwrap();
        std::fs::write(&two, b"a\nb\n").unwrap();
        let mut out = Vec::new();
        let args = [one.to_str().unwrap().to_string(), two.to_str().unwrap().to_string()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        assert!(out.is_empty());
        std::fs::write(&two, b"a\nx\nb\n").unwrap();
        let mut out = Vec::new();
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 1);
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("--- "));
        assert!(text.contains("+x"));
        crate::text::remove_scratch(&dir);
    }
}
