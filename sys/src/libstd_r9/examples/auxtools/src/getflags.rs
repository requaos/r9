//! `aux/getflags`: the Plan 9 `rc` option parser.
//!
//! `flagfmt` is a comma-separated list.  An entry is a letter, optionally
//! followed by the names of the arguments it takes: `a,b stem,c copies`.
//! The parser emits `flagX=1`, `flagX=(...)`, `*=(...)` and `status=''`.

use std::collections::{BTreeMap, BTreeSet};

/// One flag description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    /// The flag letter.
    pub flag: char,
    /// Argument names; empty for a boolean flag.
    pub arguments: Vec<String>,
}

/// A parsed `flagfmt`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlagFormat {
    /// Entries in order.
    pub specs: Vec<Spec>,
}

impl FlagFormat {
    /// Parse `flagfmt`.
    pub fn parse(text: &str) -> Self {
        let mut specs = Vec::new();
        for entry in text.split(',') {
            let entry = entry.trim();
            let mut parts: Vec<&str> = entry.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            let head = parts.remove(0);
            let Some(flag) = head.chars().next() else {
                continue;
            };
            specs.push(Spec { flag, arguments: parts.into_iter().map(str::to_owned).collect() });
        }
        Self { specs }
    }

    /// The spec for a flag.
    pub fn spec(&self, flag: char) -> Option<&Spec> {
        self.specs.iter().find(|spec| spec.flag == flag)
    }
}

/// Parsed flags and positional operands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    /// Flag values by letter; booleans have a single `"1"`.
    pub flags: BTreeMap<char, Vec<String>>,
    /// The operands.
    pub positional: Vec<String>,
}

/// Parse command-line arguments against a format.
pub fn parse(flagfmt: &str, args: &[String]) -> Result<Parsed, String> {
    let format = FlagFormat::parse(flagfmt);
    let mut parsed = Parsed::default();
    let mut at = 0;
    let mut operands = false;
    while at < args.len() {
        let arg = &args[at];
        at += 1;
        if operands {
            parsed.positional.push(arg.clone());
            continue;
        }
        if arg == "--" {
            operands = true;
            continue;
        }
        if arg == "-" || !arg.starts_with('-') {
            parsed.positional.push(arg.clone());
            continue;
        }
        let letters: Vec<char> = arg.trim_start_matches('-').chars().collect();
        let mut index = 0;
        while index < letters.len() {
            let flag = letters[index];
            index += 1;
            let Some(spec) = format.spec(flag) else {
                return Err(format!("unknown flag -{flag}"));
            };
            if spec.arguments.is_empty() {
                parsed.flags.entry(flag).or_insert_with(|| vec![String::from("1")]);
                continue;
            }
            if index < letters.len() {
                return Err(format!("flag -{flag} needs {}", spec.arguments.join(" ")));
            }
            for name in &spec.arguments {
                let Some(value) = args.get(at) else {
                    return Err(format!("flag -{flag} needs {name}"));
                };
                at += 1;
                parsed.flags.entry(flag).or_default().push(value.clone());
            }
        }
    }
    Ok(parsed)
}

/// Render the `rc` assignments `getflags` prints.
pub fn render(flagfmt: &str, parsed: &Parsed) -> String {
    let format = FlagFormat::parse(flagfmt);
    let mut out = String::new();
    let mut seen = BTreeSet::new();
    for spec in &format.specs {
        if !seen.insert(spec.flag) {
            continue;
        }
        match parsed.flags.get(&spec.flag) {
            None => {
                out.push_str(&format!("flag{}=()\n", spec.flag));
            }
            Some(values) if values.is_empty() => {
                out.push_str(&format!("flag{}=()\n", spec.flag));
            }
            Some(values) if values.len() == 1 && values[0] == "1" && spec.arguments.is_empty() => {
                out.push_str(&format!("flag{}=1\n", spec.flag));
            }
            Some(values) => {
                out.push_str(&format!("flag{}=(", spec.flag));
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        out.push(' ');
                    }
                    out.push_str(&crate::util::shell_quote(value));
                }
                out.push_str(")\n");
            }
        }
    }
    out.push_str("*=(");
    for (index, value) in parsed.positional.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push_str(&crate::util::shell_quote(value));
    }
    out.push_str(")\nstatus=''\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn bools_clusters_and_values_parse() {
        let parsed = parse("a,b stem,c copies", &words("-a -b hello -c one two tail")).unwrap();
        assert_eq!(parsed.flags[&'a'], vec![String::from("1")]);
        assert_eq!(parsed.flags[&'b'], vec![String::from("hello")]);
        assert_eq!(parsed.flags[&'c'], vec![String::from("one")]);
        assert_eq!(parsed.positional, vec![String::from("two"), String::from("tail")]);
    }

    #[test]
    fn unknown_and_missing_arguments_are_errors() {
        assert!(parse("a", &words("-x")).is_err());
        assert!(parse("b stem", &words("-b")).is_err());
        assert!(parse("b stem", &words("-bvalue")).is_err());
    }

    #[test]
    fn render_matches_plan9_rc_assignments() {
        let flagfmt = "a,b stem,c copies";
        let parsed = parse(flagfmt, &words("-a -b hello -c one two pos")).unwrap();
        let text = render(flagfmt, &parsed);
        assert_eq!(text, "flaga=1\nflagb=(hello)\nflagc=(one)\n*=(two pos)\nstatus=''\n");
        let empty = parse(flagfmt, &[]).unwrap();
        assert!(render(flagfmt, &empty).contains("flagb=()"));
    }

    #[test]
    fn format_parses_argument_names() {
        let format = FlagFormat::parse("D,H,L,x offset,y offset");
        assert_eq!(format.spec('D').unwrap().arguments.len(), 0);
        assert_eq!(format.spec('x').unwrap().arguments, vec![String::from("offset")]);
    }
}
