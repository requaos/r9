//! `cleanname` — canonicalize a path (`cleanname(1)`, libc's algorithm).

use std::io::Write;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut directory: Option<&str> = None;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-d" => {
                index += 1;
                match args.get(index) {
                    Some(value) => directory = Some(value),
                    None => {
                        let _ = writeln!(err, "usage: cleanname [-d pwd] name...");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: cleanname [-d pwd] name...");
                return 2;
            }
            other => names.push(other),
        }
        index += 1;
    }
    if names.is_empty() {
        let _ = writeln!(err, "usage: cleanname [-d pwd] name...");
        return 2;
    }
    for name in names {
        let full = match directory {
            Some(directory) if !name.starts_with('/') => format!("{directory}/{name}"),
            _ => name.to_string(),
        };
        let _ = writeln!(out, "{}", clean(&full));
    }
    0
}

/// Compress `//`, remove `.`, resolve `..`, keep a `#device/` prefix.
pub fn clean(name: &str) -> String {
    if name.is_empty() {
        return ".".into();
    }
    let (prefix, rest, rooted) = if let Some(device) = name.strip_prefix('#') {
        match device.find('/') {
            Some(index) => (name[..=index + 1].to_string(), &device[index + 1..], true),
            None => return name.to_string(),
        }
    } else if let Some(relative) = name.strip_prefix('/') {
        ("/".to_string(), relative, true)
    } else {
        (String::new(), name, false)
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if parts.last().is_some_and(|last| *last != "..") {
                parts.pop();
            } else if !rooted {
                parts.push(part);
            }
            continue;
        }
        parts.push(part);
    }
    let body = parts.join("/");
    if body.is_empty() {
        return if rooted { prefix } else { ".".into() };
    }
    format!("{prefix}{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_donor_examples() {
        assert_eq!(clean(""), ".");
        assert_eq!(clean("."), ".");
        assert_eq!(clean("/"), "/");
        assert_eq!(clean("//"), "/");
        assert_eq!(clean("//foo//bar"), "/foo/bar");
        assert_eq!(clean("foo/../bar"), "bar");
        assert_eq!(clean("foo/./bar"), "foo/bar");
        assert_eq!(clean("/../x"), "/x");
        assert_eq!(clean(".."), "..");
        assert_eq!(clean("../.."), "../..");
        assert_eq!(clean("../x"), "../x");
        assert_eq!(clean("a/../../b"), "../b");
    }

    #[test]
    fn device_prefixes_are_kept() {
        assert_eq!(clean("#c"), "#c");
        assert_eq!(clean("#c/"), "#c/");
        assert_eq!(clean("#c//dev//cons"), "#c/dev/cons");
        assert_eq!(clean("#c/../x"), "#c/x");
    }

    #[test]
    fn the_dash_option_joins_a_directory() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let args = ["-d", "/usr/glenda", "../bin", "/x/./y/"].map(str::to_string);
        assert_eq!(run(&args, &mut out, &mut err), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "/usr/bin\n/x/y\n");
    }
}
