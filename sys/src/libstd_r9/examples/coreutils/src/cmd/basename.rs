//! `basename` — the last element of a path, or with `-d` its directory.

use std::io::Write;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut directory = false;
    let mut operands = Vec::new();
    let mut index = 0;
    if args.first().is_some_and(|argument| argument == "-d") {
        directory = true;
        index = 1;
    }
    operands.extend(args[index..].iter().map(String::as_str));
    if operands.is_empty() || operands.len() > 2 {
        let _ = writeln!(err, "usage: basename [-d] string [suffix]");
        return 2;
    }
    let path = operands[0];
    if directory {
        let _ = writeln!(out, "{}", crate::text::dirname(path));
        return 0;
    }
    let mut name = match path.rfind('/') {
        Some(index) => &path[index + 1..],
        None => path,
    };
    if let Some(suffix) = operands.get(1)
        && name.len() >= suffix.len()
        && name.ends_with(suffix)
    {
        name = &name[..name.len() - suffix.len()];
    }
    let _ = writeln!(out, "{name}");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn one(parts: &[&str]) -> String {
        let mut out = Vec::new();
        assert_eq!(run(&args(parts), &mut out, &mut Vec::new()), 0);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn paths_and_suffixes() {
        assert_eq!(one(&["/a/b/c"]), "c\n");
        assert_eq!(one(&["c"]), "c\n");
        assert_eq!(one(&["/a/b.c", ".c"]), "b\n");
        assert_eq!(one(&["c", "c"]), "\n");
        assert_eq!(one(&["-d", "/a/b/c"]), "/a/b\n");
        assert_eq!(one(&["-d", "c"]), ".\n");
    }

    #[test]
    fn a_slash_alone_is_an_empty_name() {
        assert_eq!(one(&["/"]), "\n");
        assert_eq!(one(&["-d", "/"]), "/\n");
        assert_eq!(run(&args(&[]), &mut Vec::new(), &mut Vec::new()), 2);
    }
}
