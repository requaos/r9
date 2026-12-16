//! Plan 9 `ARGBEGIN`-shaped option parsing: clustered boolean flags,
//! attached or detached values, and everything after the flags operands.

use std::collections::BTreeMap;

/// Parsed options and operands.
#[derive(Debug, Default, Clone)]
pub struct Args {
    flags: BTreeMap<char, Option<String>>,
    pub operands: Vec<String>,
}

impl Args {
    /// Parse `args`.  `valued` names the flags that take a value; every
    /// other flag is boolean.  `--` ends the flags.
    pub fn parse(args: &[String], valued: &str) -> Result<Args, String> {
        let mut out = Args::default();
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg == "--" {
                out.operands.extend(args[i + 1..].iter().cloned());
                break;
            }
            if !arg.starts_with('-') || arg == "-" {
                out.operands.extend(args[i..].iter().cloned());
                break;
            }
            let chars = arg[1..].char_indices().peekable();
            for (off, c) in chars {
                if valued.contains(c) {
                    let rest = &arg[1 + off + c.len_utf8()..];
                    let val = if rest.is_empty() {
                        i += 1;
                        args.get(i).cloned().ok_or_else(|| format!("flag -{c} needs a value"))?
                    } else {
                        rest.to_string()
                    };
                    out.flags.insert(c, Some(val));
                    break;
                }
                out.flags.insert(c, None);
            }
            i += 1;
        }
        Ok(out)
    }

    pub fn has(&self, c: char) -> bool {
        self.flags.contains_key(&c)
    }

    /// Every flag given, in order.
    pub fn flags(&self) -> impl Iterator<Item = char> + '_ {
        self.flags.keys().copied()
    }

    pub fn value(&self, c: char) -> Option<&str> {
        self.flags.get(&c).and_then(|v| v.as_deref())
    }

    pub fn operand(&self, n: usize) -> Option<&str> {
        self.operands.get(n).map(String::as_str)
    }

    pub fn need(&self, n: usize, usage: &str) -> Result<&str, String> {
        self.operand(n).ok_or_else(|| usage.to_string())
    }

    fn operands_or_err(&self, n: usize, usage: &str) -> Result<&str, String> {
        self.operand(n).ok_or_else(|| usage.to_string())
    }
}

/// The operand at `n`, or the usage line as the error.
pub fn operand<'a>(args: &'a Args, n: usize, usage: &str) -> Result<&'a str, String> {
    args.operands_or_err(n, usage)
}

/// A decimal or hexadecimal number, Plan 9 style (`strtoul(s, 0, 0)`).
pub fn number(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (radix, digits) = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (16, h)
    } else if s.len() > 1 && s.starts_with('0') {
        (8, &s[1..])
    } else {
        (10, s)
    };
    u64::from_str_radix(digits, radix).map_err(|_| format!("bad number: {s}"))
}

/// A duration in milliseconds from `n`, `nms`, `ns` or `nm`.
pub fn interval_ms(s: &str) -> Result<u64, String> {
    if let Some(v) = s.strip_suffix("ms") {
        number(v)
    } else if let Some(v) = s.strip_suffix('s') {
        number(v).map(|n| n.saturating_mul(1000))
    } else if let Some(v) = s.strip_suffix('m') {
        number(v).map(|n| n.saturating_mul(60_000))
    } else {
        number(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn clustered_and_valued_flags() {
        let a = Args::parse(&v(&["-alq", "-i", "250", "-n10", "host"]), "in").unwrap();
        assert!(a.has('a') && a.has('l') && a.has('q'));
        assert_eq!(a.value('i'), Some("250"));
        assert_eq!(a.value('n'), Some("10"));
        assert_eq!(a.operands, v(&["host"]));
    }

    #[test]
    fn operands_after_the_first_word() {
        let a = Args::parse(&v(&["host", "-n"]), "n").unwrap();
        assert_eq!(a.operands, v(&["host", "-n"]));
    }

    #[test]
    fn numbers_and_intervals() {
        assert_eq!(number("0x10").unwrap(), 16);
        assert_eq!(number("010").unwrap(), 8);
        assert_eq!(interval_ms("2s").unwrap(), 2000);
    }
}
