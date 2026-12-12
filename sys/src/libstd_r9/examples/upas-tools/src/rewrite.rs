//! Plan 9 `rewrite(6)`: match a destination address against ordered rules
//! and turn it into local delivery, a pipe, an SMTP hop or an alias
//! expansion.

use std::collections::BTreeSet;

use crate::addr::MailAddr;
use crate::regex::Regex;

/// What a matched rule does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleKind {
    /// `>>`: append to a mailbox file.
    Cat,
    /// `|`: pipe through a command.
    Pipe,
    /// `alias`: replace the address and match again.
    Alias,
    /// `translate`: ask the alias translator and match again.
    Translate,
    /// `auth`: only a sender allowed to forward may use it.
    Auth,
    /// `smtp`: dispatch to a host (the port's direct-delivery extension).
    Smtp,
    /// `drop`: discard silently.
    Drop,
}

/// One rewrite rule.
#[derive(Clone, Debug)]
pub struct Rule {
    /// The address pattern, case-insensitive and anchored.
    pub pattern: Regex,
    /// The pattern text, for diagnostics.
    pub source: String,
    /// What a match does.
    pub kind: RuleKind,
    /// First replacement.
    pub arg1: String,
    /// Second replacement.
    pub arg2: String,
}

/// Where a destination finally goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Append to a local user's mailbox.
    Local(String),
    /// Append to an explicit mailbox file.
    File(String),
    /// Send over SMTP to a host.
    Remote { host: String, address: String },
    /// Run a command with the message on its input.
    Pipe(String),
    /// Refuse the destination.
    Reject(String),
    /// Discard it.
    Drop,
}

/// Alias and translation lookups the rules need.
pub trait Resolver {
    /// Expand an alias name into addresses; an empty answer is no alias.
    fn expand_alias(&mut self, name: &str) -> Vec<String>;
    /// Run a translation of a name into addresses.
    fn translate(&mut self, name: &str) -> Vec<String>;
}

/// A resolver with no aliases and no translations.
pub struct NoResolver;

impl Resolver for NoResolver {
    fn expand_alias(&mut self, _name: &str) -> Vec<String> {
        Vec::new()
    }

    fn translate(&mut self, _name: &str) -> Vec<String> {
        Vec::new()
    }
}

/// An ordered rule set.
#[derive(Clone, Debug)]
pub struct RewriteEngine {
    rules: Vec<Rule>,
    system: String,
    sender: String,
    local_domains: BTreeSet<String>,
}

impl RewriteEngine {
    /// An empty engine whose fallback sends `domain!user` to `domain`.
    pub fn new(system: impl Into<String>) -> Self {
        Self {
            rules: Vec::new(),
            system: system.into(),
            sender: String::new(),
            local_domains: BTreeSet::new(),
        }
    }

    /// The direct-delivery rules `/mail/lib/rewrite.direct` describes,
    /// with `local!user` delivered and every other hop sent by SMTP.
    pub fn builtin(system: impl Into<String>) -> Self {
        let mut engine = Self::new(system);
        for (pattern, kind, arg1, arg2) in [
            (r"local!(.*)", RuleKind::Cat, r"/mail/box/\1/mbox", ""),
            (r"([^!]*)!(.*)", RuleKind::Smtp, r"\1", r"\2@\1"),
        ] {
            engine.rules.push(Rule {
                pattern: Regex::new(pattern),
                source: pattern.to_owned(),
                kind,
                arg1: arg1.to_owned(),
                arg2: arg2.to_owned(),
            });
        }
        engine
    }

    /// Parse a rewrite file.  Blank lines and `#` comments are ignored.
    pub fn parse(text: &str, system: &str) -> Self {
        let mut engine = Self::new(system);
        for line in text.lines() {
            if let Some(rule) = parse_rule(line, system) {
                engine.rules.push(rule);
            }
        }
        engine
    }

    /// Set the sender used for `\s` expansion.
    pub fn set_sender(&mut self, sender: impl Into<String>) {
        self.sender = sender.into();
    }

    /// The sender.
    pub fn sender(&self) -> &str {
        &self.sender
    }

    /// Add a domain that is delivered locally rather than by SMTP.
    pub fn add_local_domain(&mut self, domain: impl Into<String>) {
        self.local_domains.insert(domain.into().to_ascii_lowercase());
    }

    /// The local domains.
    pub fn local_domains(&self) -> &BTreeSet<String> {
        &self.local_domains
    }

    /// The rules.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Rewrite one address.  `authorized` says whether the sender may use
    /// `auth` rules to forward.
    pub fn route(
        &self,
        address: &MailAddr,
        resolver: &mut dyn Resolver,
        authorized: bool,
    ) -> Vec<Route> {
        let candidate = self.candidate(address);
        let mut out = Vec::new();
        self.expand(&candidate, resolver, authorized, 0, &mut out);
        out
    }

    /// Rewrite several addresses.
    pub fn route_all(
        &self,
        addresses: &[MailAddr],
        resolver: &mut dyn Resolver,
        authorized: bool,
    ) -> Vec<Route> {
        let mut out = Vec::new();
        for address in addresses {
            out.extend(self.route(address, resolver, authorized));
        }
        out
    }

    /// The bang-form candidate the rules match.
    fn candidate(&self, address: &MailAddr) -> String {
        if address.domain.is_empty() || address.is_local(&self.local_domains) {
            format!("local!{}", address.local)
        } else {
            format!("{}!{}", address.domain, address.local)
        }
    }

    fn expand(
        &self,
        candidate: &str,
        resolver: &mut dyn Resolver,
        authorized: bool,
        depth: usize,
        out: &mut Vec<Route>,
    ) {
        if depth >= 32 {
            out.push(Route::Reject(String::from("rewrite: too many hops")));
            return;
        }
        let lowered = candidate.to_ascii_lowercase();
        let Some(rule) = self.rules.iter().find(|rule| rule.pattern.is_match(&lowered)) else {
            out.push(self.fallback(candidate));
            return;
        };
        let arg1 = self.substitute(&rule.arg1);
        let arg2 = self.substitute(&rule.arg2);
        match rule.kind {
            RuleKind::Cat => {
                let path = rule.pattern.expand(&arg1, &lowered);
                out.push(mailbox_route(&path));
            }
            RuleKind::Pipe => {
                let mut command = rule.pattern.expand(&arg1, &lowered);
                command.push_str(&rule.pattern.expand(&arg2, &lowered));
                out.push(Route::Pipe(command));
            }
            RuleKind::Alias => {
                let replacement = rule.pattern.expand(&arg1, &lowered);
                for part in replacement.split([',', ' ', '\t']) {
                    if part.is_empty() {
                        continue;
                    }
                    self.expand(part, resolver, authorized, depth + 1, out);
                }
            }
            RuleKind::Translate => {
                let replacement = rule.pattern.expand(&arg1, &lowered);
                let translated = resolver.translate(replacement.trim());
                if translated.is_empty() {
                    out.push(self.fallback(candidate));
                } else {
                    for part in translated {
                        self.expand(&part, resolver, authorized, depth + 1, out);
                    }
                }
            }
            RuleKind::Auth => {
                if authorized {
                    out.push(self.fallback(candidate));
                } else {
                    out.push(Route::Reject(String::from("rewrite: forwarding not authorized")));
                }
            }
            RuleKind::Smtp => {
                let host = rule.pattern.expand(&arg1, &lowered);
                let mut address = rule.pattern.expand(&arg2, &lowered);
                if address.is_empty() {
                    address = candidate.replace('!', "@");
                }
                out.push(Route::Remote { host: host.trim().to_owned(), address });
            }
            RuleKind::Drop => out.push(Route::Drop),
        }
    }

    fn fallback(&self, candidate: &str) -> Route {
        match candidate.split_once('!') {
            Some((host, user)) if host != "local" && !host.is_empty() => {
                Route::Remote { host: host.to_owned(), address: format!("{user}@{host}") }
            }
            Some((_, user)) => Route::Local(user.to_owned()),
            None => Route::Local(candidate.to_owned()),
        }
    }

    fn substitute(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('s') => out.push_str(&self.sender),
                Some('l') => out.push_str(&self.system),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
        out
    }
}

fn mailbox_route(path: &str) -> Route {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix("/mail/box/")
        && let Some((user, tail)) = rest.split_once('/')
        && tail == "mbox"
        && !user.is_empty()
    {
        return Route::Local(user.to_owned());
    }
    Route::File(path.to_owned())
}

fn parse_rule(line: &str, system: &str) -> Option<Rule> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let fields = split_fields(line);
    if fields.len() < 3 {
        return None;
    }
    let source = fields[0].replace("\\l", system);
    let kind = match fields[1].as_str() {
        ">>" => RuleKind::Cat,
        "|" => RuleKind::Pipe,
        "alias" => RuleKind::Alias,
        "translate" => RuleKind::Translate,
        "auth" => RuleKind::Auth,
        "smtp" => RuleKind::Smtp,
        "drop" => RuleKind::Drop,
        _ => return None,
    };
    Some(Rule {
        pattern: Regex::new(&source),
        source,
        kind,
        arg1: fields.get(2).cloned().unwrap_or_default(),
        arg2: fields.get(3).cloned().unwrap_or_default(),
    })
}

/// Split a rule line into fields, honouring single and double quotes and
/// keeping backslash escapes for the regex and replacement parsers.
pub fn split_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    let mut have = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' | '\'' if quote.is_none() => {
                quote = Some(ch);
                have = true;
            }
            ch if Some(ch) == quote => {
                quote = None;
            }
            '\\' => {
                current.push('\\');
                have = true;
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            ch if ch.is_whitespace() && quote.is_none() => {
                if have {
                    fields.push(std::mem::take(&mut current));
                    have = false;
                }
            }
            _ => {
                current.push(ch);
                have = true;
            }
        }
    }
    if have {
        fields.push(current);
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Aliases;

    impl Resolver for Aliases {
        fn expand_alias(&mut self, _name: &str) -> Vec<String> {
            Vec::new()
        }

        fn translate(&mut self, name: &str) -> Vec<String> {
            if name == "postmaster" { vec![String::from("glenda")] } else { Vec::new() }
        }
    }

    #[test]
    fn builtin_rules_route_local_and_remote() {
        let engine = RewriteEngine::builtin("r9");
        let routes = engine.route(&MailAddr::local("glenda"), &mut NoResolver, false);
        assert_eq!(routes, vec![Route::Local(String::from("glenda"))]);
        let routes = engine.route(&MailAddr::new("bob", "example.com"), &mut NoResolver, false);
        assert_eq!(
            routes,
            vec![Route::Remote {
                host: String::from("example.com"),
                address: String::from("bob@example.com"),
            }]
        );
        let routes = engine.route(&MailAddr::new("bob", "r9.example"), &mut NoResolver, false);
        // A domain the engine was told is local goes to the local mbox.
        let mut engine = engine;
        engine.add_local_domain("r9.example");
        let routes_local =
            engine.route(&MailAddr::new("bob", "r9.example"), &mut NoResolver, false);
        assert_eq!(routes_local, vec![Route::Local(String::from("bob"))]);
        assert_eq!(routes.len(), 1);
    }

    #[test]
    fn plan9_rules_parse_and_expand() {
        let text = r#"
# a comment
local!(.*)	>>	/mail/box/\1/mbox
([^!]*)!(.*)	smtp	\1	\2@\1
postmaster	translate	postmaster
"#;
        let engine = RewriteEngine::parse(text, "r9");
        assert_eq!(engine.rules().len(), 3);
        let local = engine.route(&MailAddr::local("glenda"), &mut Aliases, false);
        assert_eq!(local, vec![Route::Local(String::from("glenda"))]);
        let remote = engine.route(&MailAddr::new("bob", "example.com"), &mut Aliases, false);
        assert_eq!(
            remote,
            vec![Route::Remote {
                host: String::from("example.com"),
                address: String::from("bob@example.com"),
            }]
        );
    }

    #[test]
    fn pipes_aliases_and_auth() {
        let text = r#"
local!(.*)	>>	/mail/box/\1/mbox
example.com!(.*)	alias	local!glenda
example.org!(.*)	|	"/bin/upas/qer" " \s"
private!(.*)	auth	>>
"#;
        let engine = RewriteEngine::parse(text, "r9");
        let aliased = engine.route(&MailAddr::new("x", "example.com"), &mut NoResolver, false);
        assert_eq!(aliased, vec![Route::Local(String::from("glenda"))]);
        let pipe = engine.route(&MailAddr::new("x", "example.org"), &mut NoResolver, false);
        assert!(matches!(&pipe[0], Route::Pipe(command) if command.contains("qer")));
        let rejected = engine.route(&MailAddr::new("x", "private"), &mut NoResolver, false);
        assert!(matches!(&rejected[0], Route::Reject(_)));
        let fallback = engine.route(&MailAddr::new("x", "elsewhere"), &mut NoResolver, false);
        assert!(matches!(&fallback[0], Route::Remote { host, .. } if host == "elsewhere"));
    }

    #[test]
    fn fields_keep_quotes_and_escapes() {
        let fields = split_fields(r#"a "b c" '\1' d"#);
        assert_eq!(fields, vec!["a", "b c", r"\1", "d"]);
        assert!(split_fields("   ").is_empty());
    }
}
