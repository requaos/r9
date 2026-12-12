//! `walk` — walk a directory tree and print what it finds (`walk(1)`).

use std::io::Write;
use std::path::Path;

use crate::text;

#[derive(Clone, Copy)]
struct Filters {
    dirs: bool,
    files: bool,
    executable: bool,
    tmp: bool,
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut filters = Filters { dirs: true, files: true, executable: false, tmp: false };
    let mut minimum = 0usize;
    let mut maximum = usize::MAX;
    let mut format = "p".to_string();
    let mut clean = true;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-d" => {
                filters.dirs = true;
                filters.files = false;
            }
            "-f" => {
                filters.dirs = false;
                filters.files = true;
            }
            "-t" => filters.tmp = true,
            "-x" => filters.executable = true,
            "-C" => clean = false,
            "-u" => {}
            "-n" => {
                index += 1;
                match args.get(index).and_then(|value| parse_depth(value)) {
                    Some((low, high)) => {
                        minimum = low;
                        maximum = high;
                    }
                    None => {
                        let _ = writeln!(
                            err,
                            "usage: walk [-udftx] [-n mind,maxd] [-e statfmt] [file ...]"
                        );
                        return 2;
                    }
                }
            }
            "-e" => {
                index += 1;
                match args.get(index) {
                    Some(value)
                        if value.chars().all(|character| "UGMamnpqsx".contains(character)) =>
                    {
                        format = value.clone();
                    }
                    _ => {
                        let _ = writeln!(
                            err,
                            "usage: walk [-udftx] [-n mind,maxd] [-e statfmt] [file ...]"
                        );
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ =
                    writeln!(err, "usage: walk [-udftx] [-n mind,maxd] [-e statfmt] [file ...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    if names.is_empty() {
        names.push(".".into());
    }
    let mut failed = false;
    for name in &names {
        let path = if clean { crate::cmd::cleanname::clean(name) } else { name.clone() };
        match std::fs::metadata(&path) {
            Ok(metadata) if !metadata.is_dir() => {
                if filters.files && minimum == 0 {
                    let _ =
                        writeln!(out, "{}", render(&format, &path, &path, &metadata, false, true));
                }
            }
            Ok(_) => {
                walk(&path, 0, minimum, maximum, filters, &format, out);
            }
            Err(error) => {
                let _ = writeln!(err, "walk: {path}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

fn parse_depth(value: &str) -> Option<(usize, usize)> {
    match value.split_once(',') {
        Some((low, high)) => Some((
            if low.is_empty() { 0 } else { low.parse().ok()? },
            if high.is_empty() { usize::MAX } else { high.parse().ok()? },
        )),
        None => Some((0, value.parse().ok()?)),
    }
}

#[allow(clippy::too_many_arguments)]
fn walk(
    path: &str,
    depth: usize,
    minimum: usize,
    maximum: usize,
    filters: Filters,
    format: &str,
    out: &mut dyn Write,
) {
    if depth < maximum
        && let Ok(entries) = std::fs::read_dir(path)
    {
        let mut children: Vec<_> = entries.flatten().collect();
        children.sort_by_key(|entry| entry.file_name());
        for entry in children {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_path = Path::new(path).join(&name);
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                walk(
                    &child_path.to_string_lossy(),
                    depth + 1,
                    minimum,
                    maximum,
                    filters,
                    format,
                    out,
                );
                if filters.dirs && depth + 1 >= minimum {
                    let _ = writeln!(
                        out,
                        "{}",
                        render(
                            format,
                            &child_path.to_string_lossy(),
                            &name,
                            &metadata,
                            true,
                            false
                        )
                    );
                }
            } else if filters.files && depth + 1 >= minimum {
                if filters.executable && text::permission_mode(&metadata) & 0o111 == 0 {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "{}",
                    render(format, &child_path.to_string_lossy(), &name, &metadata, false, false)
                );
            }
        }
        let _ = depth;
    }
    let _ = filters.tmp;
}

fn render(
    format: &str,
    path: &str,
    name: &str,
    metadata: &std::fs::Metadata,
    _directory: bool,
    _explicit: bool,
) -> String {
    let mut fields = Vec::new();
    for directive in format.chars() {
        let field = match directive {
            'n' => name.to_string(),
            'p' => path.to_string(),
            's' => metadata.len().to_string(),
            'm' => text::mtime_seconds(metadata).to_string(),
            'a' => text::mtime_seconds(metadata).to_string(),
            'x' => format!("{:o}", text::mode_word(metadata) & 0o7777),
            'q' => "0.0.00".to_string(),
            'U' | 'G' | 'M' => "none".to_string(),
            _ => String::new(),
        };
        fields.push(field);
    }
    fields.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tree(dir: &Path) {
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file"), b"x").unwrap();
        std::fs::write(dir.join("top"), b"yy").unwrap();
    }

    #[test]
    fn names_and_sizes_are_directives() {
        let dir = text::scratch("walk");
        make_tree(&dir);
        let mut out = Vec::new();
        let args = ["-e", "n", "-d", dir.to_str().unwrap()].map(str::to_string);
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("sub\n"));
        assert!(!text.contains("file"));
        let mut out = Vec::new();
        let args = ["-e", "s", "-f", dir.to_str().unwrap()].map(str::to_string);
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("1\n"));
        assert!(text.contains("2\n"));
        text::remove_scratch(&dir);
    }

    #[test]
    fn depth_limits_are_read() {
        assert_eq!(parse_depth("2"), Some((0, 2)));
        assert_eq!(parse_depth("1,3"), Some((1, 3)));
        assert_eq!(parse_depth("1,"), Some((1, usize::MAX)));
        assert_eq!(parse_depth("x"), None);
    }
}
