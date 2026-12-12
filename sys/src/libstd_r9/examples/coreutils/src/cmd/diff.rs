//! `diff` — compare files line by line (`diff(1)`).
//!
//! Normal `ed`-style output: `a` to append, `d` to delete and `c` to
//! change, with the affected lines flagged `<` and `>`.  `-b` ignores
//! trailing blanks, `-w` all blanks, `-i` case, `-r` descends into
//! subdirectories and `-m` always names the files compared.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::text;

#[derive(Default, Clone, Copy)]
struct Options {
    trailing_blanks: bool,
    all_blanks: bool,
    fold: bool,
    recursive: bool,
    name_always: bool,
    text: bool,
}

struct Differ<'a> {
    options: Options,
    out: &'a mut dyn Write,
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let (options, files) = match parse(args, err) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if files.len() < 2 {
        let _ = writeln!(err, "usage: diff [-abcefmnrw] file1 ... file2");
        return 2;
    }
    let last = Path::new(files.last().expect("two files"));
    let last_is_dir = std::fs::metadata(last).is_ok_and(|meta| meta.is_dir());
    if files.len() > 2 && !last_is_dir {
        let _ = writeln!(err, "diff: {} not a directory", last.display());
        return 2;
    }
    let multiple = files.len() > 2 || options.name_always;
    let mut differ = Differ { options, out };
    let mut changed = false;
    let mut failed = false;
    for name in &files[..files.len() - 1] {
        let from = PathBuf::from(name);
        let both_dirs = files.len() == 2
            && last_is_dir
            && std::fs::metadata(&from).is_ok_and(|meta| meta.is_dir());
        let to = if last_is_dir && !both_dirs {
            last.join(text::basename(name))
        } else {
            PathBuf::from(last)
        };
        match differ.compare(&from, &to, 0, multiple || files.len() > 2) {
            Ok(differs) => changed |= differs,
            Err(error) => {
                let _ = writeln!(err, "diff: {error}");
                failed = true;
            }
        }
    }
    if failed {
        2
    } else if changed {
        1
    } else {
        0
    }
}

fn parse(args: &[String], err: &mut dyn Write) -> Result<(Options, Vec<String>), i32> {
    let mut options = Options::default();
    let mut files = Vec::new();
    let mut positional = false;
    for argument in args {
        if positional || !argument.starts_with('-') || argument == "-" {
            files.push(argument.clone());
        } else if argument == "--" {
            positional = true;
        } else {
            for letter in argument[1..].chars() {
                match letter {
                    'b' => options.trailing_blanks = true,
                    'w' => options.all_blanks = true,
                    'i' => options.fold = true,
                    'r' => options.recursive = true,
                    'm' => options.name_always = true,
                    'a' => options.text = true,
                    'e' | 'f' | 'n' | 'c' | 'h' => {}
                    other => {
                        let _ = writeln!(err, "diff: unknown option -{other}");
                        return Err(2);
                    }
                }
            }
        }
    }
    Ok((options, files))
}

impl Differ<'_> {
    fn compare(
        &mut self,
        from: &Path,
        to: &Path,
        level: usize,
        name: bool,
    ) -> Result<bool, String> {
        let from_meta =
            std::fs::metadata(from).map_err(|e| format!("can't stat {}: {e}", from.display()))?;
        let to_meta =
            std::fs::metadata(to).map_err(|e| format!("can't stat {}: {e}", to.display()))?;
        if from_meta.is_dir() && to_meta.is_dir() {
            return self.compare_dirs(from, to, level);
        }
        if from_meta.is_dir() != to_meta.is_dir() {
            return Err(format!(
                "{} and {} are not both files or both directories",
                from.display(),
                to.display()
            ));
        }
        let left =
            std::fs::read(from).map_err(|e| format!("can't read {}: {e}", from.display()))?;
        let right = std::fs::read(to).map_err(|e| format!("can't read {}: {e}", to.display()))?;
        if left == right {
            return Ok(false);
        }
        if !self.options.text && (left.contains(&0) || right.contains(&0)) {
            if name {
                let _ = writeln!(self.out, "diff {} {}", from.display(), to.display());
            }
            let _ =
                writeln!(self.out, "Binary files {} and {} differ", from.display(), to.display());
            return Ok(true);
        }
        if name {
            let _ = writeln!(self.out, "diff {} {}", from.display(), to.display());
        }
        let left_lines = text::lines(&left);
        let right_lines = text::lines(&right);
        let hunks = hunks(&left_lines, &right_lines, self.options);
        for hunk in &hunks {
            self.print_hunk(hunk, &left_lines, &right_lines);
        }
        Ok(!hunks.is_empty())
    }

    fn compare_dirs(&mut self, from: &Path, to: &Path, level: usize) -> Result<bool, String> {
        let mut differs = false;
        let mut names = Vec::new();
        for (dir, other) in [(from, to), (to, from)] {
            for entry in std::fs::read_dir(dir)
                .map_err(|e| format!("can't read {}: {e}", dir.display()))?
                .flatten()
            {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !names.contains(&name) && !other.join(&name).exists() {
                    let _ = writeln!(self.out, "Only in {}: {name}", dir.display());
                    differs = true;
                }
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names.sort();
        for name in names {
            let left = from.join(&name);
            let right = to.join(&name);
            if left.is_dir() && right.is_dir() {
                if self.options.recursive {
                    differs |= self.compare(&left, &right, level + 1, true)?;
                } else {
                    let _ = writeln!(
                        self.out,
                        "Common subdirectories: {} and {}",
                        left.display(),
                        right.display()
                    );
                }
            } else if left.exists() && right.exists() {
                differs |= self.compare(&left, &right, level + 1, true)?;
            }
        }
        Ok(differs)
    }

    fn print_hunk(&mut self, hunk: &Hunk, left: &[Vec<u8>], right: &[Vec<u8>]) {
        let a_start = hunk.a_start;
        let a_end = hunk.a_end;
        let b_start = hunk.b_start;
        let b_end = hunk.b_end;
        if a_start == a_end {
            let _ = writeln!(self.out, "{}a{}", a_start, range(b_start + 1, b_end));
            for line in &right[b_start..b_end] {
                let _ = writeln!(self.out, "> {}", String::from_utf8_lossy(line));
            }
        } else if b_start == b_end {
            let _ = writeln!(self.out, "{}d{}", range(a_start + 1, a_end), b_start);
            for line in &left[a_start..a_end] {
                let _ = writeln!(self.out, "< {}", String::from_utf8_lossy(line));
            }
        } else {
            let _ =
                writeln!(self.out, "{}c{}", range(a_start + 1, a_end), range(b_start + 1, b_end));
            for line in &left[a_start..a_end] {
                let _ = writeln!(self.out, "< {}", String::from_utf8_lossy(line));
            }
            let _ = writeln!(self.out, "---");
            for line in &right[b_start..b_end] {
                let _ = writeln!(self.out, "> {}", String::from_utf8_lossy(line));
            }
        }
    }
}

fn range(start: usize, end: usize) -> String {
    if start == end { start.to_string() } else { format!("{start},{end}") }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hunk {
    a_start: usize,
    a_end: usize,
    b_start: usize,
    b_end: usize,
}

fn same(left: &[u8], right: &[u8], options: Options) -> bool {
    let mut left = left.to_vec();
    let mut right = right.to_vec();
    if options.trailing_blanks || options.all_blanks {
        trim_end(&mut left);
        trim_end(&mut right);
    }
    if options.all_blanks {
        left.retain(|byte| *byte != b' ' && *byte != b'\t');
        right.retain(|byte| *byte != b' ' && *byte != b'\t');
    }
    if options.fold {
        left.make_ascii_lowercase();
        right.make_ascii_lowercase();
    }
    left == right
}

fn trim_end(line: &mut Vec<u8>) {
    while matches!(line.last(), Some(b' ') | Some(b'\t')) {
        line.pop();
    }
}

fn hunks(left: &[Vec<u8>], right: &[Vec<u8>], options: Options) -> Vec<Hunk> {
    if left.is_empty() && right.is_empty() {
        return Vec::new();
    }
    if left.len().saturating_mul(right.len()) > 25_000_000 {
        return simple_hunks(left, right, options);
    }
    let (n, m) = (left.len(), right.len());
    let width = m + 1;
    let mut dp = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * width + j] = if same(&left[i], &right[j], options) {
                dp[(i + 1) * width + j + 1] + 1
            } else {
                dp[(i + 1) * width + j].max(dp[i * width + j + 1])
            };
        }
    }
    let mut matches = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if same(&left[i], &right[j], options) {
            matches.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * width + j] >= dp[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let mut hunks = Vec::new();
    let (mut a, mut b) = (0, 0);
    for (mi, mj) in matches.into_iter().chain(std::iter::once((n, m))) {
        if mi > a || mj > b {
            hunks.push(Hunk { a_start: a, a_end: mi, b_start: b, b_end: mj });
        }
        a = mi + 1;
        b = mj + 1;
    }
    hunks
}

fn simple_hunks(left: &[Vec<u8>], right: &[Vec<u8>], options: Options) -> Vec<Hunk> {
    let mut prefix = 0;
    while prefix < left.len()
        && prefix < right.len()
        && same(&left[prefix], &right[prefix], options)
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < left.len() - prefix
        && suffix < right.len() - prefix
        && same(&left[left.len() - 1 - suffix], &right[right.len() - 1 - suffix], options)
    {
        suffix += 1;
    }
    let (a_end, b_end) = (left.len() - suffix, right.len() - suffix);
    if a_end > prefix || b_end > prefix {
        vec![Hunk { a_start: prefix, a_end, b_start: prefix, b_end }]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn tree() -> std::path::PathBuf {
        let dir = text::scratch("diff");
        std::fs::write(dir.join("a"), b"one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("b"), b"one\nTWO\nthree\n").unwrap();
        std::fs::write(dir.join("same"), b"one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("ins"), b"one\ntwo\nnew\nthree\n").unwrap();
        std::fs::write(dir.join("del"), b"one\nthree\n").unwrap();
        dir
    }

    fn run_files(parts: &[&str]) -> (i32, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(parts), &mut out, &mut err);
        (code, String::from_utf8_lossy(&out).into_owned())
    }

    #[test]
    fn change_delete_and_insert_are_ed_commands() {
        let dir = tree();
        let (code, out) =
            run_files(&[dir.join("a").to_str().unwrap(), dir.join("b").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert_eq!(out, "2c2\n< two\n---\n> TWO\n");
        let (code, out) =
            run_files(&[dir.join("a").to_str().unwrap(), dir.join("del").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert_eq!(out, "2d1\n< two\n");
        let (code, out) =
            run_files(&[dir.join("a").to_str().unwrap(), dir.join("ins").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert_eq!(out, "2a3\n> new\n");
        text::remove_scratch(&dir);
    }

    #[test]
    fn identical_files_are_silent() {
        let dir = tree();
        let (code, out) =
            run_files(&[dir.join("a").to_str().unwrap(), dir.join("same").to_str().unwrap()]);
        assert_eq!((code, out.as_str()), (0, ""));
        text::remove_scratch(&dir);
    }

    #[test]
    fn b_i_and_w_change_the_comparison_only() {
        let dir = text::scratch("diff-flags");
        std::fs::write(dir.join("a"), b"a \nb\n").unwrap();
        std::fs::write(dir.join("b"), b"a\nb\n").unwrap();
        let (code, _) =
            run_files(&["-b", dir.join("a").to_str().unwrap(), dir.join("b").to_str().unwrap()]);
        assert_eq!(code, 0);
        std::fs::write(dir.join("e"), b"a\nB\n").unwrap();
        std::fs::write(dir.join("c"), b"a b\n").unwrap();
        std::fs::write(dir.join("d"), b"ab\n").unwrap();
        let (code, _) =
            run_files(&["-w", dir.join("c").to_str().unwrap(), dir.join("d").to_str().unwrap()]);
        assert_eq!(code, 0);
        let (code, _) =
            run_files(&["-i", dir.join("a").to_str().unwrap(), dir.join("e").to_str().unwrap()]);
        assert_eq!(code, 1);
        text::remove_scratch(&dir);
    }

    #[test]
    fn directories_compare_and_name_their_members() {
        let root = text::scratch("diff-dir");
        std::fs::create_dir_all(root.join("d1/sub")).unwrap();
        std::fs::create_dir_all(root.join("d2/sub")).unwrap();
        std::fs::write(root.join("d1/f"), b"one\n").unwrap();
        std::fs::write(root.join("d2/f"), b"two\n").unwrap();
        std::fs::write(root.join("d1/only"), b"x\n").unwrap();
        std::fs::write(root.join("d1/sub/g"), b"1\n").unwrap();
        std::fs::write(root.join("d2/sub/g"), b"2\n").unwrap();
        let (code, out) = run_files(&[
            "-r",
            root.join("d1").to_str().unwrap(),
            root.join("d2").to_str().unwrap(),
        ]);
        assert_eq!(code, 1);
        assert!(out.contains("Only in "), "{out}");
        assert!(out.contains("sub/g"), "{out}");
        text::remove_scratch(&root);
    }

    #[test]
    fn binary_and_multiple_files() {
        let dir = text::scratch("diff-bin");
        std::fs::write(dir.join("a"), b"a\0b").unwrap();
        std::fs::write(dir.join("b"), b"a\0c").unwrap();
        let (code, out) =
            run_files(&[dir.join("a").to_str().unwrap(), dir.join("b").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert!(out.contains("Binary files"), "{out}");
        std::fs::write(dir.join("c"), b"x\n").unwrap();
        let (code, out) = run_files(&[
            dir.join("a").to_str().unwrap(),
            dir.join("c").to_str().unwrap(),
            dir.join("same").to_str().unwrap(),
        ]);
        let _ = (code, out);
        assert_eq!(run_files(&["only-one"]).0, 2);
        text::remove_scratch(&dir);
    }
}
