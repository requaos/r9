//! `walk` — walk a directory tree and print what it finds (`walk(1)`),
//! after Harvey's `walk.c`.
//!
//! `-e` takes stat(5)'s fields: `U` owner, `G` group, `M` last writer,
//! `a` access time, `m` modify time, `n` name, `p` path, `q` qid as
//! `path.vers.type`, `s` length and `x` the whole mode word in octal.
//! A directory is printed after what is in it; a file or directory met
//! again by its qid is not printed or walked twice.

use std::collections::HashSet;
use std::io::Write;

use crate::text::{self, Stat};

const USAGE: &str = "usage: walk [-udftx] [-n mind,maxd] [-e statfmt] [file ...]";

struct Walk {
    dirs: bool,
    files: bool,
    tmp: bool,
    executable: bool,
    unbuffered: bool,
    minimum: i64,
    maximum: i64,
    format: String,
    seen: HashSet<(u64, u16, u64)>,
}

/// walk.c's `dotpath`: with no operand the tree is `.`, printed without
/// a `./` in front and without `.` itself.
const DOT: &str = ".";

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut walk = Walk {
        dirs: true,
        files: true,
        tmp: false,
        executable: false,
        unbuffered: false,
        minimum: 0,
        maximum: i64::from(i32::MAX),
        format: "p".into(),
        seen: HashSet::new(),
    };
    let mut clean = true;
    let mut depth_given = false;
    let mut names = Vec::new();
    let mut index = 0;
    let mut options = true;
    while index < args.len() {
        let argument = args[index].as_str();
        if options && argument == "--" {
            options = false;
            index += 1;
            continue;
        }
        if !options || !argument.starts_with('-') || argument == "-" {
            names.push(argument.to_string());
            index += 1;
            continue;
        }
        let letters: Vec<char> = argument[1..].chars().collect();
        for (at, letter) in letters.iter().enumerate() {
            let mut value = || -> Option<String> {
                let attached: String = letters[at + 1..].iter().collect();
                if attached.is_empty() {
                    index += 1;
                    args.get(index).cloned()
                } else {
                    Some(attached)
                }
            };
            match letter {
                'C' => clean = false,
                'u' => walk.unbuffered = true,
                'd' => {
                    walk.dirs = true;
                    walk.files = false;
                }
                'f' => {
                    walk.files = true;
                    walk.dirs = false;
                }
                't' => walk.tmp = true,
                'x' => walk.executable = true,
                'n' => {
                    match value().as_deref().and_then(parse_depth) {
                        Some((low, high)) => {
                            if let Some(low) = low {
                                walk.minimum = low;
                            }
                            if let Some(high) = high {
                                walk.maximum = high;
                                depth_given = true;
                            }
                        }
                        None => {
                            let _ = writeln!(err, "walk: bad depth");
                            return 1;
                        }
                    }
                    break;
                }
                'e' => {
                    match value() {
                        Some(format) if format.chars().all(|ch| "UGMamnpqsx".contains(ch)) => {
                            walk.format = format;
                        }
                        Some(format) => {
                            let _ = writeln!(err, "walk: bad stfmt: {format}");
                            return 1;
                        }
                        None => {
                            let _ = writeln!(err, "{USAGE}");
                            return 2;
                        }
                    }
                    break;
                }
                _ => {
                    let _ = writeln!(err, "{USAGE}");
                    return 2;
                }
            }
        }
        index += 1;
    }
    if depth_given {
        walk.maximum += 1;
    }
    if names.is_empty() {
        let dot = stat(DOT);
        walk.walk(DOT, dot.as_ref(), true, 1, out, err);
    }
    for name in names {
        let path = if let Some(rest) = name.strip_prefix("#/") {
            format!("#/{}", slash_slash(rest))
        } else if clean {
            slash_slash(&crate::cmd::cleanname::clean(&name))
        } else {
            slash_slash(&name)
        };
        let found = stat(&path);
        match &found {
            Some(file) if !file.is_dir() => {
                if walk.files && walk.seen.insert(file.identity()) && walk.minimum < 1 {
                    walk.print(&path, text::basename(&path), file, true, out);
                }
            }
            _ => walk.walk(&path, found.as_ref(), false, 1, out, err),
        }
    }
    let _ = out.flush();
    0
}

fn stat(path: &str) -> Option<Stat> {
    std::fs::metadata(path).ok().map(|metadata| text::stat_of(&metadata))
}

/// `-n`: `max`, `min,`, or `min,max`.
fn parse_depth(value: &str) -> Option<(Option<i64>, Option<i64>)> {
    if value.is_empty() {
        return None;
    }
    match value.split_once(',') {
        Some((low, high)) => Some((
            if low.is_empty() { None } else { Some(low.parse().ok()?) },
            if high.is_empty() { None } else { Some(high.parse().ok()?) },
        )),
        None => Some((None, Some(value.parse().ok()?))),
    }
}

/// walk.c's `slashslash`: runs of `/` as one, and no trailing `/`.
fn slash_slash(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch == '/' && out.ends_with('/') {
            continue;
        }
        out.push(ch);
    }
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

impl Walk {
    /// walk.c's `dofile`: `path` is the directory a file is in, or the
    /// directory itself; `path_only` prints an operand as it was named.
    fn print(&self, path: &str, name: &str, file: &Stat, path_only: bool, out: &mut dyn Write) {
        if (self.tmp && file.qid_type & text::QTTMP == 0)
            || (self.executable && file.mode & text::DMEXEC == 0)
        {
            return;
        }
        let mut line = String::new();
        for (at, field) in self.format.chars().enumerate() {
            if at > 0 {
                line.push(' ');
            }
            match field {
                'U' => line.push_str(&file.uid),
                'G' => line.push_str(&file.gid),
                'M' => line.push_str(&file.muid),
                'a' => line.push_str(&file.atime.to_string()),
                'm' => line.push_str(&file.mtime.to_string()),
                'n' => line.push_str(name),
                'p' => {
                    let dot = path == DOT;
                    if !dot {
                        line.push_str(path);
                    }
                    if !file.is_dir() && !path_only {
                        if !dot && path != "/" {
                            line.push('/');
                        }
                        line.push_str(name);
                    }
                }
                'q' => line.push_str(&format!(
                    "{:x}.{}.{:02x}",
                    file.qid_path, file.qid_vers, file.qid_type
                )),
                's' => line.push_str(&file.length.to_string()),
                'x' => line.push_str(&format!("{:o}", file.mode)),
                _ => {}
            }
        }
        line.push('\n');
        let _ = out.write_all(line.as_bytes());
        if self.unbuffered {
            let _ = out.flush();
        }
    }

    fn walk(
        &mut self,
        path: &str,
        this: Option<&Stat>,
        is_dot: bool,
        depth: i64,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) {
        let Some(this) = this else {
            let _ = writeln!(err, "walk: path: {path}: does not exist");
            return;
        };
        if depth < self.maximum {
            match std::fs::read_dir(path) {
                Ok(entries) => {
                    for entry in entries {
                        let entry = match entry {
                            Ok(entry) => entry,
                            Err(error) => {
                                let _ = writeln!(err, "walk: {path}: {error}");
                                break;
                            }
                        };
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let child_path = if path == DOT {
                            name.clone()
                        } else if path == "/" {
                            format!("/{name}")
                        } else {
                            format!("{path}/{name}")
                        };
                        let Ok(metadata) = std::fs::metadata(&child_path) else {
                            let _ = writeln!(err, "walk: couldn't stat {child_path}");
                            continue;
                        };
                        let child = text::stat_of(&metadata);
                        if !self.seen.insert(child.identity()) {
                            continue;
                        }
                        if !child.is_dir() {
                            if self.files && depth >= self.minimum {
                                self.print(path, &name, &child, false, out);
                            }
                        } else if name == "." || name == ".." {
                            let _ = writeln!(err, "walk: . or .. named file: {path}/{name}");
                        } else if depth + 1 > self.maximum {
                            self.print(path, &name, &child, false, out);
                        } else {
                            self.walk(&child_path, Some(&child), false, depth + 1, out, err);
                        }
                    }
                }
                Err(error) => {
                    let _ = writeln!(err, "walk: couldn't open {path}: {error}");
                    return;
                }
            }
        }
        if self.dirs && depth > self.minimum && !is_dot {
            self.print(path, text::basename(path), this, false, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk_lines(parts: &[&str]) -> Vec<String> {
        let args: Vec<String> = parts.iter().map(|part| part.to_string()).collect();
        let mut out = Vec::new();
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let mut lines: Vec<String> =
            String::from_utf8(out).unwrap().lines().map(str::to_string).collect();
        lines.sort();
        lines
    }

    #[test]
    fn a_tree_is_printed_files_and_then_their_directory() {
        let dir = text::scratch("walk");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file"), b"x").unwrap();
        std::fs::write(dir.join("top"), b"yy").unwrap();
        let root = dir.to_str().unwrap();
        let args: Vec<String> = vec![root.to_string()];
        let mut out = Vec::new();
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        let sub = text.find(&format!("{root}/sub\n")).expect("sub");
        assert!(text.find(&format!("{root}/sub/file\n")).expect("file") < sub, "{text}");
        assert!(text.ends_with(&format!("{root}\n")), "the start is printed last: {text}");
        assert_eq!(
            walk_lines(&["-d", "-e", "n", root]),
            vec![text::basename(root).to_string(), "sub".into()]
        );
        assert_eq!(
            walk_lines(&["-f", "-e", "ns", root]),
            vec!["file 1".to_string(), "top 2".into()]
        );
        assert_eq!(
            walk_lines(&["-n", "1", "-e", "n", root]),
            vec![text::basename(root).to_string(), "sub".into(), "top".into()]
        );
        assert_eq!(
            walk_lines(&["-n", "1,", "-f", "-e", "n", root]),
            vec!["file".to_string(), "top".into()]
        );
        text::remove_scratch(&dir);
    }

    #[test]
    fn the_stat_fields_are_the_records() {
        let dir = text::scratch("walk-fields");
        let file = dir.join("f");
        std::fs::write(&file, b"abc").unwrap();
        let metadata = std::fs::metadata(&file).unwrap();
        let stat = text::stat_of(&metadata);
        let lines = walk_lines(&["-e", "qxsmaUGM", file.to_str().unwrap()]);
        assert_eq!(
            lines,
            vec![format!(
                "{:x}.{}.{:02x} {:o} 3 {} {} {} {} {}",
                stat.qid_path,
                stat.qid_vers,
                stat.qid_type,
                stat.mode,
                stat.mtime,
                stat.atime,
                stat.uid,
                stat.gid,
                stat.muid
            )]
        );
        assert_eq!(
            walk_lines(&["-e", "p", file.to_str().unwrap()]),
            vec![file.to_str().unwrap().to_string()]
        );
        assert!(
            walk_lines(&["-t", file.to_str().unwrap()]).is_empty(),
            "-t keeps only DMTMP files"
        );
        let mut err = Vec::new();
        assert_eq!(run(&["-e".into(), "z".into()], &mut Vec::new(), &mut err), 1);
        text::remove_scratch(&dir);
    }

    #[test]
    fn depths_and_slashes_are_read() {
        assert_eq!(parse_depth("2"), Some((None, Some(2))));
        assert_eq!(parse_depth("1,3"), Some((Some(1), Some(3))));
        assert_eq!(parse_depth("1,"), Some((Some(1), None)));
        assert_eq!(parse_depth("x"), None);
        assert_eq!(slash_slash("a//b/"), "a/b");
        assert_eq!(slash_slash("/"), "/");
    }
}
