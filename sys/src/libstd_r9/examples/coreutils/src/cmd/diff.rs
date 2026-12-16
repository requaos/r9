//! `diff` — compare files line by line (`diff(1)`).
//!
//! Normal `ed`-style output: `a` to append, `d` to delete and `c` to
//! change, with the affected lines flagged `<` and `>`.  `-b` ignores
//! trailing blanks, `-w` all blanks, `-i` case, `-r` descends into
//! subdirectories and `-m` always names the files compared.  As
//! Harvey's `diffio.c`, `-e` writes an ed script (last change first),
//! `-f` a script in forward order, `-n` names each change's file and
//! lines, `-c` shows three lines of context and `-a` the whole file.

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
    /// `e`, `f`, `n`, `c` or `a`: main.c's `mode`.
    mode: Option<char>,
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
                    'a' => options.mode = Some('a'),
                    'e' | 'f' | 'n' | 'c' => options.mode = Some(letter),
                    'h' => {}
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
        let left_lines = text::lines(&left);
        let right_lines = text::lines(&right);
        let mut hunks = hunks(&left_lines, &right_lines, self.options);
        if name && !hunks.is_empty() {
            let mode = self.options.mode.map(|mode| format!("-{mode} ")).unwrap_or_default();
            let _ = writeln!(self.out, "diff {mode}{} {}", from.display(), to.display());
        }
        if self.options.mode == Some('e') {
            hunks.reverse();
        }
        let files = Files {
            names: [from.display().to_string(), to.display().to_string()],
            lines: [&left_lines, &right_lines],
        };
        if matches!(self.options.mode, Some('c' | 'a')) {
            self.context(&hunks, &files);
        } else {
            for hunk in &hunks {
                self.print_hunk(hunk, &files);
            }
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

    /// diffio.c's `change`, for a hunk in the half-open lines it holds.
    fn print_hunk(&mut self, hunk: &Hunk, files: &Files) {
        let (a, b, c, d) = hunk.inclusive();
        let verb = if a > b {
            'a'
        } else if c > d {
            'd'
        } else {
            'c'
        };
        let header = match self.options.mode {
            Some('e') => format!("{}{verb}", c_range(a, b, ",")),
            Some('f') => format!("{verb}{}", c_range(a, b, " ")),
            Some('n') => format!(
                "{}:{} {verb} {}:{}",
                files.names[0],
                c_range(a, b, ","),
                files.names[1],
                c_range(c, d, ",")
            ),
            _ => format!("{}{verb}{}", c_range(a, b, ","), c_range(c, d, ",")),
        };
        let _ = writeln!(self.out, "{header}");
        let classic = matches!(self.options.mode, None | Some('n'));
        if classic {
            self.fetch(files.lines[0], a, b, "< ");
            if a <= b && c <= d {
                let _ = writeln!(self.out, "---");
            }
        }
        self.fetch(files.lines[1], c, d, if classic { "> " } else { "" });
        if !classic && c <= d {
            let _ = writeln!(self.out, ".");
        }
    }

    /// Lines `a..=b` (1-based) of `lines`, each after `prefix`.
    fn fetch(&mut self, lines: &[Vec<u8>], a: usize, b: usize, prefix: &str) {
        let a = a.max(1);
        for line in lines.iter().take(b).skip(a - 1) {
            let _ = writeln!(self.out, "{prefix}{}", String::from_utf8_lossy(line));
        }
    }

    /// diffio.c's `flushchanges`: changes within six lines share a hunk of
    /// three lines' context (`-c`), or the whole file is one (`-a`).
    fn context(&mut self, hunks: &[Hunk], files: &Files) {
        const LINES: usize = 3;
        let changes: Vec<(usize, usize, usize, usize)> =
            hunks.iter().map(Hunk::inclusive).collect();
        let (left_len, right_len) = (files.lines[0].len(), files.lines[1].len());
        let mut i = 0;
        while i < changes.len() {
            let mut j = i;
            while j + 1 < changes.len() && changes[j].1 + 1 + 2 * LINES > changes[j + 1].0 {
                j += 1;
            }
            let mut j = j + 1;
            let (mut a, mut b, mut c, mut d) = (
                changes[i].0.saturating_sub(LINES).max(1),
                (changes[j - 1].1 + LINES).min(left_len),
                changes[i].2.saturating_sub(LINES).max(1),
                (changes[j - 1].3 + LINES).min(right_len),
            );
            if self.options.mode == Some('a') {
                (a, b, c, d) = (1, left_len, 1, right_len);
                j = changes.len();
            }
            let _ = writeln!(
                self.out,
                "{}:{} - {}:{}",
                files.names[0],
                c_range(a, b, ","),
                files.names[1],
                c_range(c, d, ",")
            );
            let mut at = a;
            while i < j {
                let (ca, cb, cc, cd) = changes[i];
                if ca > at {
                    self.fetch(files.lines[0], at, ca - 1, "  ");
                }
                self.fetch(files.lines[0], ca, cb, "- ");
                self.fetch(files.lines[1], cc, cd, "+ ");
                at = cb + 1;
                i += 1;
            }
            self.fetch(files.lines[0], at, b, "  ");
        }
    }
}

struct Files<'a> {
    names: [String; 2],
    lines: [&'a [Vec<u8>]; 2],
}

/// diffio.c's `range`: the smaller of `a` and `b`, then `sep` and `b`
/// when `a < b`.
fn c_range(a: usize, b: usize, separator: &str) -> String {
    if a < b { format!("{a}{separator}{b}") } else { b.min(a).to_string() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hunk {
    a_start: usize,
    a_end: usize,
    b_start: usize,
    b_end: usize,
}

impl Hunk {
    /// The hunk as `change(a, b, c, d)` takes it: 1-based, inclusive,
    /// `a > b` for an append and `c > d` for a delete.
    fn inclusive(&self) -> (usize, usize, usize, usize) {
        (self.a_start + 1, self.a_end, self.b_start + 1, self.b_end)
    }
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
    fn e_is_an_ed_script_last_change_first_that_ed_applies() {
        let dir = text::scratch("diff-e");
        let old = "one\ntwo\nthree\nfour\nfive\n";
        let new = "zero\none\nTWO\nthree\nfive\nsix\n";
        std::fs::write(dir.join("a"), old).unwrap();
        std::fs::write(dir.join("b"), new).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());
        let (code, script) = run_files(&["-e", a, b]);
        assert_eq!(code, 1);
        assert_eq!(script, "5a\nsix\n.\n4d\n2c\nTWO\n.\n0a\nzero\n.\n");
        let mut editor = crate::cmd::ed::Editor::new();
        let mut out = Vec::new();
        editor.script(&format!("e {a}\n{script}w\n"), &mut out);
        assert_eq!(std::fs::read_to_string(dir.join("a")).unwrap(), new);
        std::fs::write(dir.join("a"), old).unwrap();
        let (_, forward) = run_files(&["-f", a, b]);
        assert_eq!(forward, "a0\nzero\n.\nc2\nTWO\n.\nd4\na5\nsix\n.\n");
        let (_, named) = run_files(&["-n", a, b]);
        assert!(named.starts_with(&format!("{a}:0 a {b}:1\n> zero\n{a}:2 c {b}:3\n")), "{named}");
        let (_, header) = run_files(&["-me", a, b]);
        assert!(header.starts_with(&format!("diff -e {a} {b}\n5a\n")), "{header}");
        text::remove_scratch(&dir);
    }

    #[test]
    fn c_shows_three_lines_of_context_and_a_the_whole_file() {
        let dir = text::scratch("diff-c");
        let old: String = (1..=12).map(|n| format!("{n}\n")).collect();
        let new = old.replace("6\n", "six\n");
        std::fs::write(dir.join("a"), &old).unwrap();
        std::fs::write(dir.join("b"), &new).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());
        let (_, out) = run_files(&["-c", a, b]);
        assert_eq!(out, format!("{a}:3,9 - {b}:3,9\n  3\n  4\n  5\n- 6\n+ six\n  7\n  8\n  9\n"));
        let (_, out) = run_files(&["-a", a, b]);
        assert!(out.starts_with(&format!("{a}:1,12 - {b}:1,12\n  1\n")), "{out}");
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
