//! The Plan 9 plumbing rule language: matching messages against `type`,
//! `src`, `dst`, `wdir`, `data` and `attr` clauses, extracting `file:line`
//! addresses and expanding `plumb to` / `plumb start` actions.

use std::collections::BTreeMap;

use crate::regex::{Match, Regex};

/// A plumbing message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlumbMessage {
    /// The sender's address, if any.
    pub src: String,
    /// The destination, if the message already has one.
    pub dst: String,
    /// The working directory a relative file name is resolved against.
    pub wdir: String,
    /// The message type (`text`, `image`, ...).
    pub kind: String,
    /// Extra attributes.
    pub attr: BTreeMap<String, String>,
    /// The message body.
    pub data: String,
}

impl PlumbMessage {
    /// A text message from `src`.
    pub fn text(src: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            src: src.into(),
            dst: String::new(),
            wdir: String::from("/"),
            kind: String::from("text"),
            attr: BTreeMap::new(),
            data: data.into(),
        }
    }
}

/// What a matching rule asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlumbAction {
    /// Send the message to a named destination.
    To(String),
    /// Run a command.
    Start(String),
}

/// One parsed rule.
#[derive(Clone, Debug)]
pub struct PlumbRule {
    /// The `type is` clause.
    pub kind: Option<Regex>,
    /// The `src is` clause.
    pub src: Option<Regex>,
    /// The `dst is` clause.
    pub dst: Option<Regex>,
    /// The `wdir is` clause.
    pub wdir: Option<Regex>,
    /// The `data matches` clause.
    pub data: Option<Regex>,
    /// The `attr is name=pattern` clauses.
    pub attr: Vec<(String, Regex)>,
    /// The action.
    pub action: PlumbAction,
}

/// A set of rules, in file order.
#[derive(Clone, Debug, Default)]
pub struct RuleSet {
    rules: Vec<PlumbRule>,
}

/// One dispatched rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlumbOutcome {
    /// The action to take.
    pub action: PlumbAction,
    /// The message with its destination and expanded attributes.
    pub message: PlumbMessage,
}

impl RuleSet {
    /// An empty rule set.
    pub fn new() -> Self {
        Self::default()
    }

    /// The rules, in order.
    pub fn rules(&self) -> &[PlumbRule] {
        &self.rules
    }

    /// Parse Plan 9 plumbing rules.  Comments begin with `#`; a rule ends
    /// at its `plumb to` or `plumb start` line.
    pub fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        let mut current = RuleBuilder::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, rest) = match line.split_once(char::is_whitespace) {
                Some((key, rest)) => (key, rest.trim()),
                None => (line, ""),
            };
            match key {
                "type" | "src" | "dst" | "wdir" | "data" => {
                    let value = clause_value(rest);
                    let regex = Regex::new(value);
                    match key {
                        "type" => current.kind = Some(regex),
                        "src" => current.src = Some(regex),
                        "dst" => current.dst = Some(regex),
                        "wdir" => current.wdir = Some(regex),
                        _ => current.data = Some(regex),
                    }
                }
                "attr" => {
                    let value = clause_value(rest);
                    if let Some((name, pattern)) = value.split_once('=') {
                        current.attr.push((name.trim().to_owned(), Regex::new(pattern.trim())));
                    } else if !value.is_empty() {
                        current.attr.push((value.to_owned(), Regex::new(".*")));
                    }
                }
                "plumb" => {
                    let (verb, argument) = match rest.split_once(char::is_whitespace) {
                        Some((verb, argument)) => (verb, argument.trim()),
                        None => (rest, ""),
                    };
                    let action = match verb {
                        "to" if !argument.is_empty() => PlumbAction::To(argument.to_owned()),
                        "start" if !argument.is_empty() => PlumbAction::Start(argument.to_owned()),
                        _ => continue,
                    };
                    if let Some(rule) = current.take(action) {
                        rules.push(rule);
                    }
                }
                _ => {}
            }
        }
        Self { rules }
    }

    /// The rules every `r9` session starts with: `file:line` opens in
    /// `edit`, and `file:line:col` does too.
    pub fn plan9_default() -> Self {
        Self::parse(
            "type is text\ndata matches '([^ :]+):([0-9]+):([0-9]+)'\nplumb to edit\n\n\
             type is text\ndata matches '([^ :]+):([0-9]+)'\nplumb to edit\n",
        )
    }

    /// Match a message and return every rule that fired.
    pub fn dispatch(&self, message: &PlumbMessage) -> Vec<PlumbOutcome> {
        let mut out = Vec::new();
        for rule in &self.rules {
            let Some(data_match) = rule.matches(message) else { continue };
            let destination = match &rule.action {
                PlumbAction::To(dst) => PlumbAction::To(expand(dst, message, data_match.as_ref())),
                PlumbAction::Start(command) => {
                    PlumbAction::Start(expand(command, message, data_match.as_ref()))
                }
            };
            let mut delivered = message.clone();
            if let PlumbAction::To(dst) = &destination {
                delivered.dst = dst.clone();
            }
            if let Some(found) = &data_match
                && let Some(slot) = found.captures.get(1).copied().flatten()
            {
                delivered
                    .attr
                    .insert(String::from("file"), slice_chars(&message.data, slot.0, slot.1));
            }
            if let Some(found) = &data_match
                && let Some(slot) = found.captures.get(2).copied().flatten()
            {
                delivered
                    .attr
                    .insert(String::from("line"), slice_chars(&message.data, slot.0, slot.1));
            }
            out.push(PlumbOutcome { action: destination, message: delivered });
        }
        out
    }
}

impl PlumbRule {
    fn matches(&self, message: &PlumbMessage) -> Option<Option<Match>> {
        if let Some(kind) = &self.kind
            && !kind.is_full_match(&message.kind)
        {
            return None;
        }
        if let Some(src) = &self.src
            && !src.is_full_match(&message.src)
        {
            return None;
        }
        if let Some(dst) = &self.dst
            && !dst.is_full_match(&message.dst)
        {
            return None;
        }
        if let Some(wdir) = &self.wdir
            && !wdir.is_full_match(&message.wdir)
        {
            return None;
        }
        for (name, pattern) in &self.attr {
            let value = message.attr.get(name)?;
            if !pattern.is_full_match(value) {
                return None;
            }
        }
        match &self.data {
            None => Some(None),
            Some(pattern) => pattern.find(&message.data).map(Some),
        }
    }
}

#[derive(Default)]
struct RuleBuilder {
    kind: Option<Regex>,
    src: Option<Regex>,
    dst: Option<Regex>,
    wdir: Option<Regex>,
    data: Option<Regex>,
    attr: Vec<(String, Regex)>,
}

impl RuleBuilder {
    fn take(&mut self, action: PlumbAction) -> Option<PlumbRule> {
        let rule = PlumbRule {
            kind: self.kind.take(),
            src: self.src.take(),
            dst: self.dst.take(),
            wdir: self.wdir.take(),
            data: self.data.take(),
            attr: std::mem::take(&mut self.attr),
            action,
        };
        Some(rule)
    }
}

fn clause_value(rest: &str) -> &str {
    let rest = rest.trim();
    let rest =
        rest.strip_prefix("matches ").or_else(|| rest.strip_prefix("is ")).unwrap_or(rest).trim();
    if rest.len() >= 2 {
        let bytes = rest.as_bytes();
        let first = bytes[0];
        let last = bytes[rest.len() - 1];
        if (first == b'\'' && last == b'\'') || (first == b'"' && last == b'"') {
            return &rest[1..rest.len() - 1];
        }
    }
    rest
}

fn slice_chars(text: &str, start: usize, end: usize) -> String {
    text.chars().skip(start).take(end.saturating_sub(start)).collect()
}

fn expand(template: &str, message: &PlumbMessage, found: Option<&Match>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }
        let mut name = String::new();
        while let Some(&next) = chars.peek() {
            if next.is_ascii_alphanumeric() || next == '_' {
                name.push(next);
                chars.next();
            } else {
                break;
            }
        }
        if name.is_empty() {
            out.push('$');
            continue;
        }
        if let Ok(index) = name.parse::<usize>() {
            if let Some(found) = found
                && let Some((start, end)) = found.captures.get(index).copied().flatten()
            {
                out.push_str(&slice_chars(&message.data, start, end));
            }
            continue;
        }
        let value = match name.as_str() {
            "src" => Some(message.src.clone()),
            "dst" => Some(message.dst.clone()),
            "wdir" => Some(message.wdir.clone()),
            "type" => Some(message.kind.clone()),
            "data" => Some(message.data.clone()),
            "file" => capture_text(message, found, 1)
                .or_else(|| split_file_line(&message.data).map(|(file, _)| file)),
            "line" => capture_text(message, found, 2)
                .or_else(|| split_file_line(&message.data).map(|(_, line)| line.to_string())),
            "col" => capture_text(message, found, 3),
            other => message.attr.get(other).cloned(),
        };
        if let Some(value) = value {
            out.push_str(&value);
        }
    }
    out
}

fn capture_text(message: &PlumbMessage, found: Option<&Match>, index: usize) -> Option<String> {
    let found = found?;
    let (start, end) = found.captures.get(index).copied().flatten()?;
    Some(slice_chars(&message.data, start, end))
}

/// Split a `file:line` address, the `data` shape plumbing rules match.
pub fn split_file_line(text: &str) -> Option<(String, usize)> {
    let text = text.trim();
    let (path, line) = text.rsplit_once(':')?;
    let line = line.parse::<usize>().ok()?;
    let path = path.trim();
    if path.is_empty() || path.contains(char::is_whitespace) {
        return None;
    }
    Some((path.to_owned(), line))
}

/// Resolve a plumbing file address against a working directory.
pub fn resolve_path(wdir: &str, path: &str) -> String {
    if path.starts_with('/') {
        return path.to_owned();
    }
    let wdir = wdir.trim_end_matches('/');
    if wdir.is_empty() { format!("/{path}") } else { format!("{wdir}/{path}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_matches_type_src_and_data() {
        let rules = RuleSet::parse(
            "# open source locations\n\
             type is text\n\
             src is /src/.*\n\
             data matches '([^ :]+):([0-9]+)'\n\
             plumb to edit\n",
        );
        let mut message = PlumbMessage::text("/src/main.rs", "/src/main.rs:42");
        assert_eq!(rules.dispatch(&message).len(), 1);
        let outcome = &rules.dispatch(&message)[0];
        assert_eq!(outcome.action, PlumbAction::To(String::from("edit")));
        assert_eq!(outcome.message.attr.get("file").map(String::as_str), Some("/src/main.rs"));
        assert_eq!(outcome.message.attr.get("line").map(String::as_str), Some("42"));

        message.kind = String::from("image");
        assert!(rules.dispatch(&message).is_empty());
        message.kind = String::from("text");
        message.src = String::from("/other/x.c");
        assert!(rules.dispatch(&message).is_empty());
        message.src = String::from("/src/main.rs");
        message.data = String::from("no address here");
        assert!(rules.dispatch(&message).is_empty());
    }

    #[test]
    fn start_commands_expand_captures_and_attributes() {
        let rules = RuleSet::parse(
            "attr is kind=bug\n\
             data matches '([^ ]+) ([0-9]+)'\n\
             plumb start /bin/echo $file $line $kind\n",
        );
        let mut message = PlumbMessage::text("tester", "src/main.rs 12");
        message.attr.insert(String::from("kind"), String::from("bug"));
        let outcomes = rules.dispatch(&message);
        assert_eq!(outcomes.len(), 1);
        assert_eq!(
            outcomes[0].action,
            PlumbAction::Start(String::from("/bin/echo src/main.rs 12 bug"))
        );
    }

    #[test]
    fn file_line_addresses_and_relative_resolution() {
        assert_eq!(split_file_line("src/lib.rs:120"), Some((String::from("src/lib.rs"), 120)));
        assert_eq!(split_file_line("https://example.com/x"), None);
        assert_eq!(split_file_line("plain"), None);
        assert_eq!(resolve_path("/src", "lib.rs"), "/src/lib.rs");
        assert_eq!(resolve_path("/", "/etc/rc"), "/etc/rc");
    }
}
