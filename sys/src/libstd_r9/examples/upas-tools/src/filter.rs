//! The filterkit helpers — `deliver`, `filter`, `list`, `token` — and the
//! mailing-list manager `mlmgr`/`mlowner`.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use upas::rfc5322::encode_base64;

use crate::mbox::MailStore;
use crate::regex::Regex;
use crate::send::CommandRunner;
use crate::util::{from_line, now_unix};

/// One mailing-list pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// The regular expression source, lowercased.
    pub regex: String,
    /// Whether a match only refuses the message (`!match`).
    pub bang: bool,
}

/// A `filterkit/list` pattern file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatternFile {
    /// The patterns in file order.
    pub patterns: Vec<Pattern>,
}

impl PatternFile {
    /// Parse a pattern file: `~regexp` or `=exact`, optionally prefixed `!`.
    pub fn parse(text: &str) -> Self {
        let mut patterns = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut token = line.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            let bang = token.starts_with('!');
            if bang {
                token.remove(0);
            }
            let regex = if let Some(exact) = token.strip_prefix('=') {
                escape_regex(exact)
            } else if let Some(regex) = token.strip_prefix('~') {
                regex.to_owned()
            } else {
                continue;
            };
            patterns.push(Pattern { regex, bang });
        }
        Self { patterns }
    }

    /// Read and parse a pattern file.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        Ok(Self::parse(&fs::read_to_string(path)?))
    }

    /// Check one address: `None` for no match, `Some(bang)` for a match.
    pub fn check(&self, address: &str) -> Option<bool> {
        let address = address.to_ascii_lowercase();
        self.patterns.iter().find_map(|pattern| {
            Regex::new(&pattern.regex).is_match(&address).then_some(pattern.bang)
        })
    }

    /// Check several addresses.  The answer is `Err("no match")`,
    /// `Err("!match")` or `Ok(())`.
    pub fn check_all(&self, addresses: &[String]) -> Result<(), &'static str> {
        let mut bang = false;
        let mut any = false;
        for address in addresses {
            if let Some(is_bang) = self.check(address) {
                any = true;
                if is_bang {
                    bang = true;
                } else {
                    return Ok(());
                }
            }
        }
        match (any, bang) {
            (true, true) => Err("!match"),
            _ => Err("no match"),
        }
    }

    /// Add addresses not already matched, and answer the lines added.
    pub fn add(&mut self, addresses: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for address in addresses {
            if self.check(address).is_some() {
                continue;
            }
            let simplified = simplify(address);
            let line = format!("{simplified}\t{address}");
            out.push(line);
            self.patterns.push(Pattern {
                regex: simplified.trim_start_matches('~').to_owned(),
                bang: false,
            });
        }
        out
    }

    /// The file text.
    pub fn to_text(&self) -> String {
        self.patterns
            .iter()
            .map(|pattern| {
                let prefix = if pattern.bang { "!" } else { "" };
                format!("{prefix}{}\n", pattern.regex.trim_matches(['^', '$']))
            })
            .collect()
    }
}

fn escape_regex(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if "*+?()[]{}|\\^$.".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Reduce an address to the two most significant domain elements.
pub fn simplify(address: &str) -> String {
    let lower = address.to_ascii_lowercase();
    let Some((user, domain)) = lower.rsplit_once('@') else {
        return format!("={lower}");
    };
    let domain = domain.trim_end_matches('.');
    let parts: Vec<&str> = domain.split('.').collect();
    let keep = if domain.ends_with(".uk") { 3 } else { 2 };
    let tail = parts[parts.len().saturating_sub(keep)..].join(".");
    format!("~{}@(.*\\.)?{}", escape_regex(user), escape_regex(&tail))
}

/// A time-window unsubscribe token, as `filterkit/token` makes one.
pub fn make_token(key: &str, unix: i64) -> String {
    let bucket = unix - unix.rem_euclid(3600);
    let message = format!("token:{bucket}");
    let digest = hmac_sha256(key.as_bytes(), message.as_bytes());
    encode_base64(&digest)[..5].to_owned()
}

/// Check a token against the last two weeks.
pub fn check_token(key: &str, text: &str, now: i64) -> bool {
    for day in 0..14 {
        let token = make_token(key, now - day * 24 * 60 * 60);
        if text.contains(&token) {
            return true;
        }
    }
    false
}

/// How `deliver` should dispose of a message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliverConfig {
    /// The envelope sender.
    pub sender: String,
    /// The recipient name.
    pub recipient: String,
    /// An explicit mailbox, overriding the recipient.
    pub mailbox: Option<String>,
    /// A command to pipe through instead.
    pub command: Option<String>,
}

/// Deliver a message and answer the actions taken.
pub fn deliver_message(
    config: &DeliverConfig,
    raw: &[u8],
    store: &mut dyn MailStore,
    runner: &mut dyn CommandRunner,
) -> std::io::Result<Vec<String>> {
    if let Some(command) = &config.command {
        return match runner.run(command, raw) {
            Ok(()) => Ok(vec![format!("piped to {command}")]),
            Err(error) => Ok(vec![format!("pipe failed: {error}")]),
        };
    }
    let mailbox = config
        .mailbox
        .clone()
        .or_else(|| config.recipient.rsplit('!').next().map(str::to_owned))
        .unwrap_or_else(|| String::from("none"));
    store.append(&mailbox, &from_line(&config.sender, now_unix()), raw)?;
    Ok(vec![format!("delivered to {mailbox}")])
}

/// One `send/filter` rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterRule {
    /// The sender pattern.
    pub pattern: Regex,
    /// The mailbox replacement.
    pub replacement: String,
}

/// Parse `regexp file` pairs.
pub fn parse_filter_rules(pairs: &[String]) -> Vec<FilterRule> {
    pairs
        .chunks(2)
        .filter(|chunk| chunk.len() == 2)
        .map(|chunk| FilterRule { pattern: Regex::new(&chunk[0]), replacement: chunk[1].clone() })
        .collect()
}

/// Which mailbox a message goes to: the first matching rule's replacement,
/// or the default.
pub fn choose_mailbox(
    default: &str,
    rules: &[FilterRule],
    sender: &str,
    header: &str,
    body: &str,
    search_header: bool,
    search_body: bool,
) -> String {
    for rule in rules {
        if let Some(caps) = rule.pattern.captures(sender) {
            let _ = caps;
            return rule.pattern.expand(&rule.replacement, sender);
        }
        if search_header && rule.pattern.is_match(header) {
            return rule.pattern.expand(&rule.replacement, header);
        }
        if search_body && rule.pattern.is_match(body) {
            return rule.pattern.expand(&rule.replacement, body);
        }
    }
    default.to_owned()
}

/// Apply a filter rule set to a message and deliver it.
pub fn filter_and_deliver(
    config: &DeliverConfig,
    rules: &[FilterRule],
    raw: &[u8],
    store: &mut dyn MailStore,
    search_header: bool,
    search_body: bool,
) -> std::io::Result<String> {
    let mailbox = choose_mailbox(
        config.mailbox.as_deref().unwrap_or(&config.recipient),
        rules,
        &config.sender,
        &crate::mail::headers_text(raw),
        &crate::mail::body_text(raw),
        search_header,
        search_body,
    );
    store.append(&mailbox, &from_line(&config.sender, now_unix()), raw)?;
    Ok(mailbox)
}

/// A mailing list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailingList {
    /// The list name.
    pub name: String,
    /// Subscribed addresses.
    pub members: BTreeSet<String>,
}

impl MailingList {
    /// An empty list.
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), members: BTreeSet::new() }
    }

    /// The owner address.
    pub fn owner(&self) -> String {
        format!("{}-owner", self.name)
    }

    /// Add a member.
    pub fn add(&mut self, address: impl Into<String>) -> bool {
        self.members.insert(address.into().to_ascii_lowercase())
    }

    /// Remove a member.
    pub fn remove(&mut self, address: &str) -> bool {
        self.members.remove(&address.to_ascii_lowercase())
    }

    /// The members.
    pub fn expand(&self) -> Vec<String> {
        self.members.iter().cloned().collect()
    }

    /// Parse the list file.
    pub fn parse(name: &str, text: &str) -> Self {
        let mut list = Self::new(name);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            list.members.insert(line.to_ascii_lowercase());
        }
        list
    }

    /// The list file's text.
    pub fn to_text(&self) -> String {
        let mut out = format!("# r9 mailing list {}\n", self.name);
        for member in &self.members {
            out.push_str(member);
            out.push('\n');
        }
        out
    }

    /// Save the list under a root.
    pub fn save(&self, root: &Path) -> std::io::Result<PathBuf> {
        if !valid_list_name(&self.name) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad list name"));
        }
        fs::create_dir_all(root)?;
        let path = root.join(format!("{}.list", self.name));
        fs::write(&path, self.to_text())?;
        Ok(path)
    }

    /// Load a list from a root.
    pub fn load(root: &Path, name: &str) -> std::io::Result<Self> {
        if !valid_list_name(name) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad list name"));
        }
        let path = root.join(format!("{name}.list"));
        Ok(Self::parse(name, &fs::read_to_string(path)?))
    }
}

fn valid_list_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 128
        && !name.contains(['/', '\\', '\0'])
}

/// Apply an `mlmgr` operation to a list directory.
pub fn mlmgr(root: &Path, name: &str, operation: Operation) -> std::io::Result<MailingList> {
    let mut list = match MailingList::load(root, name) {
        Ok(list) => list,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => MailingList::new(name),
        Err(error) => return Err(error),
    };
    match operation {
        Operation::Create => {}
        Operation::Add(address) => {
            list.add(address);
        }
        Operation::Remove(address) => {
            list.remove(&address);
        }
    }
    list.save(root)?;
    Ok(list)
}

/// An `mlmgr` operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// `-c`: create the list.
    Create,
    /// `-a`: subscribe an address.
    Add(String),
    /// `-r`: unsubscribe an address.
    Remove(String),
}

/// Build the `pipeto` script text for a list owner.
pub fn mlowner_script(list: &str, mail_root: &str) -> String {
    format!(
        "#!/bin/rc\n# deliver to the {list} owner\n/bin/upas/mlowner {mail_root}/{list}.list {list}\n"
    )
}

// A compact SHA-256 for the time-window token; no external dependency.
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 of a byte slice.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 64];
        for (index, word) in block.chunks(4).enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16].wrapping_add(s0).wrapping_add(w[index - 7]).wrapping_add(s1);
        }
        let mut a = h;
        for index in 0..64 {
            let s1 = a[4].rotate_right(6) ^ a[4].rotate_right(11) ^ a[4].rotate_right(25);
            let ch = (a[4] & a[5]) ^ (!a[4] & a[6]);
            let temp1 = a[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a[0].rotate_right(2) ^ a[0].rotate_right(13) ^ a[0].rotate_right(22);
            let maj = (a[0] & a[1]) ^ (a[0] & a[2]) ^ (a[1] & a[2]);
            let temp2 = s0.wrapping_add(maj);
            a[7] = a[6];
            a[6] = a[5];
            a[5] = a[4];
            a[4] = a[3].wrapping_add(temp1);
            a[3] = a[2];
            a[2] = a[1];
            a[1] = a[0];
            a[0] = temp1.wrapping_add(temp2);
        }
        for index in 0..8 {
            h[index] = h[index].wrapping_add(a[index]);
        }
    }
    let mut out = [0u8; 32];
    for (index, word) in h.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&sha256(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + message.len());
    inner.extend(block.iter().map(|byte| byte ^ 0x36));
    inner.extend_from_slice(message);
    let inner_hash = sha256(&inner);
    let mut outer = Vec::with_capacity(96);
    outer.extend(block.iter().map(|byte| byte ^ 0x5c));
    outer.extend_from_slice(&inner_hash);
    sha256(&outer)
}

/// Write pattern lines to a file, appending.
pub fn append_patterns(path: &Path, lines: &[String]) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path)?;
    for line in lines {
        writeln!(file, "{line}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbox::MemMailStore;

    struct NoRunner;

    impl CommandRunner for NoRunner {
        fn run(&mut self, _command: &str, _input: &[u8]) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn sha256_and_hmac_known_answers() {
        assert_eq!(
            sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad
            ]
        );
        assert_eq!(
            hmac_sha256(b"key", b"The quick brown fox jumps over the lazy dog"),
            [
                0xf7, 0xbc, 0x83, 0xf4, 0x30, 0x53, 0x84, 0x24, 0xb1, 0x32, 0x98, 0xe6, 0xaa, 0x6f,
                0xb1, 0x43, 0xef, 0x4d, 0x59, 0xa1, 0x49, 0x46, 0x17, 0x59, 0x97, 0x47, 0x9d, 0xbc,
                0x2d, 0x1a, 0x3c, 0xd8
            ]
        );
    }

    #[test]
    fn tokens_expire_after_two_weeks() {
        let now = 1_136_214_245;
        let token = make_token("secret", now);
        assert_eq!(token.len(), 5);
        assert!(check_token("secret", &format!("unsubscribe {token}"), now));
        assert!(check_token("secret", &token, now + 13 * 86_400));
        assert!(!check_token("secret", &token, now + 15 * 86_400));
        assert!(!check_token("other", &token, now));
    }

    #[test]
    fn list_patterns_check_and_add() {
        let text = "=glenda\n~.*@(.*\\.)?example\\.com\n!~.*@spam\\.example\n";
        let mut patterns = PatternFile::parse(text);
        assert_eq!(patterns.check("glenda"), Some(false));
        assert_eq!(patterns.check("bob@mail.example.com"), Some(false));
        assert_eq!(patterns.check("x@spam.example"), Some(true));
        assert_eq!(patterns.check("nobody@elsewhere.org"), None);
        assert_eq!(patterns.check_all(&[String::from("glenda")]), Ok(()));
        assert_eq!(patterns.check_all(&[String::from("x@spam.example")]), Err("!match"));
        let added = patterns.add(&[String::from("carol@elsewhere.org")]);
        assert_eq!(added.len(), 1);
        assert!(patterns.check("carol@elsewhere.org").is_some());
        assert_eq_simplified();
    }

    fn assert_eq_simplified() {
        assert_eq!(simplify("glenda"), "=glenda");
        assert_eq!(simplify("bob@mail.example.com"), "~bob@(.*\\.)?example\\.com");
        assert_eq!(simplify("x@a.b.co.uk"), "~x@(.*\\.)?b\\.co\\.uk");
    }

    #[test]
    fn deliver_writes_to_a_mailbox_or_pipes() {
        let mut store = MemMailStore::new();
        let mut runner = NoRunner;
        let config = DeliverConfig {
            sender: String::from("alice@example.com"),
            recipient: String::from("bob"),
            ..DeliverConfig::default()
        };
        let out =
            deliver_message(&config, b"Subject: d\n\nbody\n", &mut store, &mut runner).unwrap();
        assert_eq!(out, vec![String::from("delivered to bob")]);
        assert_eq!(store.messages("bob").unwrap().len(), 1);
        let pipe = DeliverConfig { command: Some(String::from("cat")), ..DeliverConfig::default() };
        let out = deliver_message(&pipe, b"x", &mut store, &mut runner).unwrap();
        assert!(out[0].starts_with("piped"));
    }

    #[test]
    fn filter_rules_pick_a_mailbox() {
        let rules = parse_filter_rules(&[
            String::from(".*@spam\\.example"),
            String::from("/mail/box/spam/mbox"),
            String::from(".*@friends\\.example"),
            String::from("/mail/box/friends/mbox"),
        ]);
        let chosen =
            choose_mailbox("/mail/box/inbox/mbox", &rules, "x@spam.example", "", "", false, false);
        assert_eq!(chosen, "/mail/box/spam/mbox");
        let default =
            choose_mailbox("/mail/box/inbox/mbox", &rules, "x@other.example", "", "", false, false);
        assert_eq!(default, "/mail/box/inbox/mbox");
    }

    #[test]
    fn mailing_lists_manage_members_and_owner() {
        let dir = crate::util::TempDir::new("ml").unwrap();
        let list = mlmgr(dir.path(), "announce", Operation::Create).unwrap();
        assert!(list.members.is_empty());
        let list =
            mlmgr(dir.path(), "announce", Operation::Add(String::from("A@example.com"))).unwrap();
        assert_eq!(list.expand(), vec![String::from("a@example.com")]);
        let list =
            mlmgr(dir.path(), "announce", Operation::Add(String::from("b@example.com"))).unwrap();
        assert_eq!(list.members.len(), 2);
        assert_eq!(list.owner(), "announce-owner");
        let list = mlmgr(dir.path(), "announce", Operation::Remove(String::from("a@example.com")))
            .unwrap();
        assert_eq!(list.expand(), vec![String::from("b@example.com")]);
        assert!(mlowner_script("announce", "/mail/lib").contains("mlowner"));
        let reloaded = MailingList::load(dir.path(), "announce").unwrap();
        assert_eq!(reloaded, list);
        assert!(MailingList::new("../escape").save(dir.path()).is_err());
        assert!(MailingList::load(dir.path(), "../escape").is_err());
    }
}
