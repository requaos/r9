//! `-P patternfile` (Harvey exportfs/pattern.c): `+ re` lines every
//! exported path must match, `- re` lines none may.

use regex::Regex;

#[derive(Debug, Default)]
pub struct Patterns {
    include: Vec<Regex>,
    exclude: Vec<Regex>,
}

impl Patterns {
    /// `exclusions`: lines shorter than two bytes or without a blank
    /// second byte are ignored.
    pub fn parse(text: &str) -> Result<Patterns, String> {
        let mut p = Patterns::default();
        for line in text.lines() {
            let b = line.as_bytes();
            if b.len() < 2 || b[1] != b' ' {
                continue;
            }
            let list = match b[0] {
                b'+' => &mut p.include,
                b'-' => &mut p.exclude,
                _ => continue,
            };
            let re = Regex::new(&normalize(&line[2..]))
                .map_err(|e| format!("bad pattern {}: {e}", &line[2..]))?;
            list.push(re);
        }
        Ok(p)
    }

    pub fn load(file: &str) -> Result<Patterns, String> {
        let text = std::fs::read_to_string(file).map_err(|_| "cannot open patternfile".to_string())?;
        Patterns::parse(&text)
    }

    /// `excludefile`: `path` is exportfs's own (`./a/b`); the patterns see
    /// it without its dot (`/a/b`, `/` for the root).
    pub fn excluded(&self, path: &str) -> bool {
        let p = match path.get(1..) {
            Some("") | None => "/",
            Some(rest) => rest,
        };
        self.include.iter().any(|re| !re.is_match(p)) || self.exclude.iter().any(|re| re.is_match(p))
    }
}

/// regexp(6) escapes as Rust's regex spells them (coreutils' rule): a
/// backslash before a letter or digit is that literal, braces are literal.
fn normalize(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(e @ ('n' | 't')) => {
                    out.push('\\');
                    out.push(e);
                }
                Some(e) if e.is_ascii_alphanumeric() => out.push(e),
                Some(e) => {
                    out.push('\\');
                    out.push(e);
                }
                None => out.push('\\'),
            },
            '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn includes_and_excludes() {
        let p = Patterns::parse("+ ^/(usr|tmp)?\n- \\.secret$\n# comment\nx\n").unwrap();
        assert!(!p.excluded("."));
        assert!(!p.excluded("./usr/glenda"));
        assert!(p.excluded("./usr/glenda/key.secret"));
        let only = Patterns::parse("+ ^/(pub(/.*)?)?$\n").unwrap();
        assert!(only.excluded("./priv"));
        assert!(!only.excluded("./pub/a"));
        assert!(!only.excluded("."));
    }

    #[test]
    fn plan9_escapes() {
        assert_eq!(normalize("a{1}\\d"), "a\\{1\\}d");
        assert!(Patterns::parse("- (\n").is_err());
    }
}
