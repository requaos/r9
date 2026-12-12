//! Mail addresses: RFC 5322 forms, Plan 9 bang paths and local names.

use std::collections::BTreeSet;

use upas::{Address, parse_addresses};

/// A routing address: a local part and a domain.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MailAddr {
    /// The local part, as written (case preserved).
    pub local: String,
    /// The domain, lowercased.  Empty for a bare local name.
    pub domain: String,
}

impl MailAddr {
    /// A bare local name.
    pub fn local(name: impl Into<String>) -> Self {
        Self { local: name.into(), domain: String::new() }
    }

    /// A local part in a domain.
    pub fn new(local: impl Into<String>, domain: impl Into<String>) -> Self {
        Self { local: local.into(), domain: domain.into().to_ascii_lowercase() }
    }

    /// Parse one address.  Accepts `local@domain`, `domain!local`,
    /// `system!domain!local`, angle brackets and a display name.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if let Some((_, inner)) = text.rsplit_once('<')
            && let Some(inner) = inner.strip_suffix('>')
        {
            return Self::parse(inner);
        }
        let text = text.trim_matches(['<', '>']).trim();
        if text.is_empty() {
            return None;
        }
        if let Some((local, domain)) = text.rsplit_once('@') {
            let local = local.trim();
            let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
            if local.is_empty() || domain.is_empty() {
                return None;
            }
            return Some(Self { local: local.to_owned(), domain });
        }
        if let Some((head, last)) = text.rsplit_once('!') {
            // `domain!user`: everything before the last bang is the route.
            let local = last.trim();
            let domain = head.rsplit('!').next().unwrap_or(head).trim().to_ascii_lowercase();
            if local.is_empty() {
                return None;
            }
            return Some(Self { local: local.to_owned(), domain });
        }
        if text.contains(char::is_whitespace) {
            return None;
        }
        Some(Self::local(text))
    }

    /// The address in `local@domain` form; a bare local name stays bare.
    pub fn address(&self) -> String {
        if self.domain.is_empty() {
            self.local.clone()
        } else if self.local.is_empty() {
            self.domain.clone()
        } else {
            format!("{}@{}", self.local, self.domain)
        }
    }

    /// The Plan 9 bang form: `domain!local`, or the local name alone.
    pub fn bang(&self) -> String {
        if self.domain.is_empty() {
            self.local.clone()
        } else {
            format!("{}!{}", self.domain, self.local)
        }
    }

    /// Whether the domain is one this system accepts.
    pub fn is_local(&self, local_domains: &BTreeSet<String>) -> bool {
        self.domain.is_empty() || local_domains.contains(&self.domain) || local_domains.contains("")
    }

    /// The comparison key: local and domain lowercased.
    pub fn key(&self) -> String {
        format!("{}@{}", self.local.to_ascii_lowercase(), self.domain.to_ascii_lowercase())
    }

    /// Rewrite the local part, keeping the domain.
    pub fn with_local(&self, local: impl Into<String>) -> Self {
        Self { local: local.into(), domain: self.domain.clone() }
    }
}

/// Parse a header address list into routing addresses.
pub fn parse_list(value: &str) -> Vec<MailAddr> {
    parse_addresses(value)
        .into_iter()
        .filter_map(|Address { address, .. }| MailAddr::parse(&address))
        .collect()
}

/// Parse a comma or whitespace separated recipient list as a command line
/// carries it.  Groups and quoted display names are kept together.
pub fn parse_recipients(values: &[String]) -> Vec<MailAddr> {
    let mut out = Vec::new();
    for value in values {
        for field in upas::rfc5322::split_address_list(value) {
            if let Some(address) = MailAddr::parse(&field) {
                out.push(address);
            }
        }
    }
    out
}

/// Canonicalise a list: lowercased, de-duplicated, order preserved.
pub fn unique(addrs: Vec<MailAddr>) -> Vec<MailAddr> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for addr in addrs {
        if seen.insert(addr.key()) {
            out.push(addr);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_parse_in_every_plan9_shape() {
        assert_eq!(
            MailAddr::parse("alice@Example.COM"),
            Some(MailAddr::new("alice", "example.com"))
        );
        assert_eq!(MailAddr::parse("example.com!bob"), Some(MailAddr::new("bob", "example.com")));
        assert_eq!(
            MailAddr::parse("gw!example.com!carol"),
            Some(MailAddr::new("carol", "example.com"))
        );
        assert_eq!(MailAddr::parse("dave"), Some(MailAddr::local("dave")));
        assert_eq!(
            MailAddr::parse("Alice <alice@example.com>"),
            Some(MailAddr::new("alice", "example.com"))
        );
        assert_eq!(MailAddr::parse("@example.com"), None);
    }

    #[test]
    fn forms_and_locality() {
        let addr = MailAddr::new("Bob", "Example.Com");
        assert_eq!(addr.address(), "Bob@example.com");
        assert_eq!(addr.bang(), "example.com!Bob");
        assert_eq!(addr.key(), "bob@example.com");
        let mut domains = BTreeSet::new();
        domains.insert(String::from("example.com"));
        assert!(addr.is_local(&domains));
        assert!(!MailAddr::new("bob", "elsewhere.org").is_local(&domains));
        assert!(MailAddr::local("bob").is_local(&domains));
    }

    #[test]
    fn lists_are_split_and_deduplicated() {
        let parsed = parse_recipients(&[String::from("a@b, c@d"), String::from("A@B")]);
        assert_eq!(parsed.len(), 3);
        assert_eq!(unique(parsed).len(), 2);
        assert_eq!(parse_list("Alice <a@b>, c@d").len(), 2);
    }
}
