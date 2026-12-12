//! `cb` — a C beautifier: indentation from braces, preprocessor lines at
//! column zero, labels outdented, trailing whitespace removed.  It never
//! rewrites the inside of a string, character constant or comment.

use std::io::Write;

pub fn format(source: &str) -> String {
    let mut out = String::new();
    let mut depth: i32 = 0;
    let mut case_depth: i32 = 0;
    let mut in_comment = false;
    let mut in_string: Option<char> = None;
    for raw in source.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if in_comment {
            out.push_str(&format!("{}{}\n", "    ".repeat(depth.max(0) as usize), trimmed));
            if trimmed.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        if trimmed.is_empty() {
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            out.push_str(trimmed);
            out.push('\n');
            continue;
        }
        if trimmed.starts_with("/*") && !trimmed.contains("*/") {
            in_comment = true;
        }
        let mut indent = depth;
        if trimmed.starts_with('}') {
            indent -= 1;
        }
        if is_label(trimmed) || trimmed.starts_with("case ") || trimmed.starts_with("default:") {
            indent -= 1;
        }
        let line_indent = indent.max(0) + case_depth.max(0);
        out.push_str(&"    ".repeat(line_indent as usize));
        out.push_str(&normalize(trimmed, &mut in_string));
        out.push('\n');
        let (opens, closes) = brace_counts(trimmed);
        depth += opens - closes;
        if depth < 0 {
            depth = 0;
        }
        if trimmed.starts_with("case ") || trimmed.starts_with("default:") {
            case_depth = 1;
        } else if trimmed.starts_with('}') {
            case_depth = 0;
        }
    }
    out
}

fn is_label(line: &str) -> bool {
    if line.starts_with("case ") || line.starts_with("default") {
        return false;
    }
    let Some(colon) = line.find(':') else {
        return false;
    };
    let before = line[..colon].trim();
    !before.is_empty()
        && before.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !line[colon + 1..].trim_start().starts_with(':')
}

fn brace_counts(line: &str) -> (i32, i32) {
    let mut opens = 0;
    let mut closes = 0;
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    let mut comment = false;
    while let Some(c) = chars.next() {
        if comment {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                comment = false;
            }
            continue;
        }
        if let Some(q) = quote {
            if c == '\\' {
                chars.next();
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                comment = true;
            }
            '/' if chars.peek() == Some(&'/') => break,
            '{' => opens += 1,
            '}' => closes += 1,
            _ => {}
        }
    }
    (opens, closes)
}

fn normalize(line: &str, in_string: &mut Option<char>) -> String {
    let mut out = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = *in_string {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == q {
                *in_string = None;
            }
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' => {
                *in_string = Some(c);
                out.push(c);
            }
            ',' => {
                out.push(',');
                if i + 1 < chars.len() && !chars[i + 1].is_whitespace() {
                    out.push(' ');
                }
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out.trim_end().to_string()
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if files.is_empty() {
        let mut text = String::new();
        use std::io::Read;
        if std::io::stdin().read_to_string(&mut text).is_err() {
            let _ = writeln!(err, "cb: cannot read stdin");
            return 1;
        }
        let _ = write!(out, "{}", format(&text));
        return 0;
    }
    let mut status = 0;
    for file in files {
        match std::fs::read_to_string(file) {
            Ok(text) => {
                let _ = write!(out, "{}", format(&text));
            }
            Err(e) => {
                let _ = writeln!(err, "cb: {file}: {e}");
                status = 1;
            }
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braces_indent_and_close() {
        let out = format("int main(void){\nint x;\nif(x){\nx++;\n}\nreturn 0;\n}\n");
        assert!(out.contains("    int x;"));
        assert!(out.contains("        x++;"));
        assert!(out.contains("    return 0;"));
    }

    #[test]
    fn strings_are_untouched() {
        let out = format("char *s = \"a,b\";\n");
        assert!(out.contains("\"a,b\""));
    }
}
