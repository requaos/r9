//! RFC 3501 IMAP4rev1: the `upas/imap4d` server over a mailbox store.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};

use crate::mbox::{Flag, MailStore, StoredMessage};
use crate::util::{MONTH_NAMES, civil_time};

const MAX_APPEND_LITERAL: usize = 16 * 1024 * 1024;

/// One message as IMAP presents it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImapMessage {
    /// The RFC 5322 bytes.
    pub raw: Vec<u8>,
    /// The stable UID.
    pub uid: u64,
    /// Its flags.
    pub flags: BTreeSet<Flag>,
    /// Arrival time.
    pub internal_date: i64,
}

impl ImapMessage {
    /// A message from a stored message.
    pub fn from_stored(stored: &StoredMessage) -> Self {
        Self {
            raw: stored.raw.clone(),
            uid: stored.uid,
            flags: stored.flags.clone(),
            internal_date: stored.internal_date,
        }
    }

    /// The flags rendered for a FETCH response.
    pub fn flags_text(&self) -> String {
        let names: Vec<&str> = self.flags.iter().map(|flag| flag.name()).collect();
        format!("({})", names.join(" "))
    }

    fn parsed(&self) -> upas::Message {
        upas::Message::parse(&self.raw)
    }
}

/// The IMAP state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImapState {
    /// Waiting for LOGIN.
    NotAuthenticated,
    /// Logged in, no mailbox selected.
    Authenticated,
    /// A mailbox is selected.
    Selected,
    /// LOGOUT was answered.
    Logout,
}

/// A refused LOGIN: an optional untagged `* NO [ALERT]` line and the
/// tagged NO text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub alert: Option<String>,
    pub text: String,
}

impl Refusal {
    pub fn new(text: impl Into<String>) -> Self {
        Self { alert: None, text: text.into() }
    }
}

/// The mailboxes of a logged-in user.
pub type Mailboxes = BTreeMap<String, Vec<ImapMessage>>;

/// How LOGIN is checked (Harvey imap4d loginCmd).  On success the process
/// has become the user and their mailboxes come back.
pub trait ImapAuth {
    fn login(&mut self, user: &str, password: &str) -> Result<Mailboxes, Refusal>;
}

/// Harvey's default: LOGIN is refused without -c or -p.
#[derive(Debug, Default)]
pub struct NoPlaintext;

impl ImapAuth for NoPlaintext {
    fn login(&mut self, _user: &str, _password: &str) -> Result<Mailboxes, Refusal> {
        Err(Refusal::new("LOGIN plaintext passwords disallowed"))
    }
}

/// An IMAP server conversation.
pub struct ImapServer {
    auth: Box<dyn ImapAuth>,
    state: ImapState,
    mailboxes: BTreeMap<String, Vec<ImapMessage>>,
    selected: Option<String>,
    read_only: bool,
    pending_append: Option<PendingAppend>,
}

#[derive(Clone, Debug)]
struct PendingAppend {
    tag: String,
    mailbox: String,
    flags: BTreeSet<Flag>,
    length: usize,
}

impl ImapServer {
    /// A server that has not logged anyone in; `auth` checks LOGIN.
    pub fn new(auth: Box<dyn ImapAuth>) -> Self {
        let mut mailboxes = BTreeMap::new();
        mailboxes.insert(String::from("INBOX"), Vec::new());
        Self {
            auth,
            state: ImapState::NotAuthenticated,
            mailboxes,
            selected: None,
            read_only: false,
            pending_append: None,
        }
    }

    /// `-a`: the caller is already authenticated (imap4d.c preauth).
    pub fn preauth(mut mailboxes: Mailboxes) -> Self {
        let mut server = Self::new(Box::new(NoPlaintext));
        mailboxes.entry(String::from("INBOX")).or_default();
        server.mailboxes = mailboxes;
        server.state = ImapState::Authenticated;
        server
    }

    /// Load every mailbox of a store.
    pub fn load_store<S: MailStore>(store: &mut S) -> io::Result<Mailboxes> {
        let mut mailboxes = BTreeMap::new();
        for mailbox in store.mailboxes()? {
            let messages = store.messages(&mailbox)?.iter().map(ImapMessage::from_stored).collect();
            mailboxes.insert(mailbox, messages);
        }
        Ok(mailboxes)
    }

    /// Load one mailbox as INBOX.
    pub fn load_inbox<S: MailStore>(store: &mut S, mailbox: &str) -> io::Result<Mailboxes> {
        let mut mailboxes = BTreeMap::new();
        let messages = store.messages(mailbox)?.iter().map(ImapMessage::from_stored).collect();
        mailboxes.insert(String::from("INBOX"), messages);
        Ok(mailboxes)
    }

    /// The current state.
    pub fn state(&self) -> ImapState {
        self.state
    }

    /// The selected mailbox.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// The messages of a mailbox.
    pub fn mailbox(&self, name: &str) -> Option<&[ImapMessage]> {
        self.mailboxes.get(name).map(Vec::as_slice)
    }

    /// Whether a literal is expected next.
    pub fn pending_literal(&self) -> Option<usize> {
        self.pending_append.as_ref().map(|pending| pending.length)
    }

    /// Answer one command line.  The last line is the tagged response.
    pub fn command(&mut self, line: &str) -> Vec<String> {
        if self.state == ImapState::Logout {
            return vec![String::from("* BAD already logged out")];
        }
        if self.pending_append.is_some() {
            return vec![String::from("* BAD literal expected")];
        }
        let line = line.trim_end_matches(['\r', '\n']);
        let Some((tag, rest)) = line.split_once(char::is_whitespace) else {
            return vec![format!("{line} BAD expected a tagged command")];
        };
        if tag.starts_with('*') || tag.starts_with('+') {
            return vec![format!("{tag} BAD a client command needs a tag")];
        }
        let rest = rest.trim();
        let (verb, args) = match rest.split_once(char::is_whitespace) {
            Some((verb, args)) => (verb.to_ascii_uppercase(), args.trim()),
            None => (rest.to_ascii_uppercase(), ""),
        };
        let mut replies = Vec::new();
        let status = self.dispatch(&verb, args, &mut replies);
        let (word, text) = match status {
            ImapStatus::Ok(text) => ("OK", text),
            ImapStatus::No(text) => ("NO", text),
            ImapStatus::Bad(text) => ("BAD", text),
            ImapStatus::Continue(text) => {
                if let Some(pending) = self.pending_append.as_mut() {
                    pending.tag = tag.to_owned();
                }
                replies.push(format!("+ {text}"));
                return replies;
            }
        };
        replies.push(format!("{tag} {word} {text}"));
        replies
    }

    /// Accept the bytes of an APPEND literal.
    pub fn feed_literal(&mut self, data: &[u8]) -> Vec<String> {
        let Some(pending) = self.pending_append.take() else {
            return vec![String::from("* BAD no literal expected")];
        };
        if data.len() != pending.length {
            return vec![format!("{} BAD literal length mismatch", pending.tag)];
        }
        let raw = unframe(data);
        let mailbox = self.mailboxes.entry(pending.mailbox.clone()).or_default();
        let uid = mailbox.iter().map(|message| message.uid).max().unwrap_or(0) + 1;
        mailbox.push(ImapMessage {
            raw,
            uid,
            flags: pending.flags,
            internal_date: crate::util::now_unix(),
        });
        vec![format!("{} OK APPEND completed", pending.tag)]
    }

    fn dispatch(&mut self, verb: &str, args: &str, replies: &mut Vec<String>) -> ImapStatus {
        match (self.state, verb) {
            (_, "CAPABILITY") => {
                replies.push(String::from("* CAPABILITY IMAP4rev1 LITERAL+ SASL-IR UIDPLUS"));
                ImapStatus::Ok(String::from("CAPABILITY completed"))
            }
            (_, "NOOP") => ImapStatus::Ok(String::from("NOOP completed")),
            (_, "LOGOUT") => {
                replies.push(String::from("* BYE r9 IMAP4rev1 server logging out"));
                self.state = ImapState::Logout;
                ImapStatus::Ok(String::from("LOGOUT completed"))
            }
            (ImapState::NotAuthenticated, "LOGIN") => self.login(args, replies),
            (ImapState::NotAuthenticated, _) => ImapStatus::Bad(String::from("authenticate first")),
            (_, "SELECT") => self.select(args, false, replies),
            (_, "EXAMINE") => self.select(args, true, replies),
            (_, "LIST") => self.list(args, replies),
            (_, "LSUB") => self.list(args, replies),
            (_, "STATUS") => self.status(args, replies),
            (_, "CREATE") => self.create(args),
            (_, "DELETE") => self.delete(args),
            (_, "RENAME") => self.rename(args),
            (_, "APPEND") => self.append(args),
            (ImapState::Authenticated, _) => {
                ImapStatus::Bad(String::from("select a mailbox first"))
            }
            (ImapState::Selected, "CHECK") => ImapStatus::Ok(String::from("CHECK completed")),
            (ImapState::Selected, "CLOSE") => {
                if !self.read_only {
                    self.expunge();
                }
                self.selected = None;
                self.read_only = false;
                self.state = ImapState::Authenticated;
                ImapStatus::Ok(String::from("CLOSE completed"))
            }
            (ImapState::Selected, "EXPUNGE") => {
                if self.read_only {
                    return ImapStatus::No(String::from("mailbox is read-only"));
                }
                self.expunge_with_replies(replies);
                ImapStatus::Ok(String::from("EXPUNGE completed"))
            }
            (ImapState::Selected, "FETCH") => self.fetch(args, false, replies),
            (ImapState::Selected, "STORE") => self.store(args, false, replies),
            (ImapState::Selected, "SEARCH") => self.search(args, false, replies),
            (ImapState::Selected, "COPY") => self.copy(args),
            (ImapState::Selected, "UID") => self.uid(args, replies),
            _ => ImapStatus::Bad(format!("unknown command {verb}")),
        }
    }

    fn login(&mut self, args: &str, replies: &mut Vec<String>) -> ImapStatus {
        let fields = split_args(args);
        if fields.len() < 2 {
            return ImapStatus::Bad(String::from("LOGIN needs a user and a password"));
        }
        match self.auth.login(&fields[0], &fields[1]) {
            Ok(mut mailboxes) => {
                mailboxes.entry(String::from("INBOX")).or_default();
                self.mailboxes = mailboxes;
                self.state = ImapState::Authenticated;
                ImapStatus::Ok(String::from("LOGIN succeeded"))
            }
            Err(refusal) => {
                if let Some(alert) = refusal.alert {
                    replies.push(format!("* NO [ALERT] {alert}"));
                }
                ImapStatus::No(refusal.text)
            }
        }
    }

    fn select(&mut self, args: &str, read_only: bool, replies: &mut Vec<String>) -> ImapStatus {
        let fields = split_args(args);
        let Some(name) = fields.first() else {
            return ImapStatus::Bad(String::from("SELECT needs a mailbox"));
        };
        if !self.mailboxes.contains_key(name) {
            return ImapStatus::No(String::from("no such mailbox"));
        }
        self.selected = Some(name.clone());
        self.read_only = read_only;
        self.state = ImapState::Selected;
        let messages = self.mailboxes.get(name).map(Vec::as_slice).unwrap_or(&[]);
        let recent =
            messages.iter().filter(|message| message.flags.contains(&Flag::Recent)).count();
        let uidnext = messages.iter().map(|message| message.uid).max().unwrap_or(0) + 1;
        replies.push(String::from("* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)"));
        replies.push(format!("* {} EXISTS", messages.len()));
        replies.push(format!("* {recent} RECENT"));
        replies.push(String::from("* OK [UIDVALIDITY 1] UIDs valid"));
        replies.push(format!("* OK [UIDNEXT {uidnext}] predicted next UID"));
        replies.push(String::from(
            "* OK [PERMANENTFLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft \\*)] flags permitted",
        ));
        let mode = if read_only { "READ-ONLY" } else { "READ-WRITE" };
        ImapStatus::Ok(format!("[{mode}] SELECT completed"))
    }

    fn list(&self, args: &str, replies: &mut Vec<String>) -> ImapStatus {
        let fields = split_args(args);
        let pattern = fields.get(1).cloned().unwrap_or_else(|| String::from("*"));
        for name in self.mailboxes.keys() {
            if glob_match(&pattern, name) {
                replies.push(format!("* LIST (\\HasNoChildren) \"/\" \"{name}\""));
            }
        }
        ImapStatus::Ok(String::from("LIST completed"))
    }

    fn status(&self, args: &str, replies: &mut Vec<String>) -> ImapStatus {
        let fields = split_args(args);
        let Some(name) = fields.first() else {
            return ImapStatus::Bad(String::from("STATUS needs a mailbox"));
        };
        let Some(messages) = self.mailboxes.get(name) else {
            return ImapStatus::No(String::from("no such mailbox"));
        };
        let unseen = messages.iter().filter(|message| !message.flags.contains(&Flag::Seen)).count();
        let recent =
            messages.iter().filter(|message| message.flags.contains(&Flag::Recent)).count();
        let uidnext = messages.iter().map(|message| message.uid).max().unwrap_or(0) + 1;
        let mut parts = Vec::new();
        for field in fields.iter().skip(1) {
            for item in field.trim_matches(['(', ')']).split_whitespace() {
                match item.to_ascii_uppercase().as_str() {
                    "MESSAGES" => parts.push(format!("MESSAGES {}", messages.len())),
                    "RECENT" => parts.push(format!("RECENT {recent}")),
                    "UIDNEXT" => parts.push(format!("UIDNEXT {uidnext}")),
                    "UIDVALIDITY" => parts.push(String::from("UIDVALIDITY 1")),
                    "UNSEEN" => parts.push(format!("UNSEEN {unseen}")),
                    _ => {}
                }
            }
        }
        replies.push(format!("* STATUS {name} ({})", parts.join(" ")));
        ImapStatus::Ok(String::from("STATUS completed"))
    }

    fn create(&mut self, args: &str) -> ImapStatus {
        let fields = split_args(args);
        let Some(name) = fields.first() else {
            return ImapStatus::Bad(String::from("CREATE needs a mailbox"));
        };
        if self.mailboxes.contains_key(name) {
            return ImapStatus::No(String::from("mailbox exists"));
        }
        self.mailboxes.insert(name.clone(), Vec::new());
        ImapStatus::Ok(String::from("CREATE completed"))
    }

    fn delete(&mut self, args: &str) -> ImapStatus {
        let fields = split_args(args);
        let Some(name) = fields.first() else {
            return ImapStatus::Bad(String::from("DELETE needs a mailbox"));
        };
        if name.eq_ignore_ascii_case("INBOX") {
            return ImapStatus::No(String::from("cannot delete INBOX"));
        }
        if self.mailboxes.remove(name).is_none() {
            return ImapStatus::No(String::from("no such mailbox"));
        }
        ImapStatus::Ok(String::from("DELETE completed"))
    }

    fn rename(&mut self, args: &str) -> ImapStatus {
        let fields = split_args(args);
        if fields.len() < 2 {
            return ImapStatus::Bad(String::from("RENAME needs two mailboxes"));
        }
        if self.mailboxes.contains_key(&fields[1]) {
            return ImapStatus::No(String::from("target mailbox already exists"));
        }
        let Some(messages) = self.mailboxes.remove(&fields[0]) else {
            return ImapStatus::No(String::from("no such mailbox"));
        };
        if fields[0].eq_ignore_ascii_case("INBOX") {
            self.mailboxes.insert(String::from("INBOX"), Vec::new());
        }
        self.mailboxes.insert(fields[1].clone(), messages);
        ImapStatus::Ok(String::from("RENAME completed"))
    }

    fn append(&mut self, args: &str) -> ImapStatus {
        let fields = split_args(args);
        if fields.len() < 2 {
            return ImapStatus::Bad(String::from("APPEND needs a mailbox and a literal"));
        }
        let Some(length) = fields.iter().rev().find_map(|field| {
            field
                .strip_prefix('{')
                .and_then(|rest| rest.trim_end_matches('}').parse::<usize>().ok())
        }) else {
            return ImapStatus::Bad(String::from("APPEND needs a literal length"));
        };
        if length > MAX_APPEND_LITERAL {
            return ImapStatus::No(String::from("APPEND literal exceeds maximum size"));
        }
        let flags = fields
            .iter()
            .find(|field| field.starts_with('('))
            .map(|field| parse_flag_list(field))
            .unwrap_or_default();
        self.pending_append =
            Some(PendingAppend { tag: String::new(), mailbox: fields[0].clone(), flags, length });
        // The caller adds the tag; command's caller fills it in feed_literal.
        ImapStatus::Continue(String::from("Ready for literal data"))
    }

    fn selected_messages(&self) -> &[ImapMessage] {
        self.selected
            .as_ref()
            .and_then(|name| self.mailboxes.get(name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn expunge(&mut self) {
        if let Some(name) = self.selected.clone()
            && let Some(messages) = self.mailboxes.get_mut(&name)
        {
            messages.retain(|message| !message.flags.contains(&Flag::Deleted));
        }
    }

    fn expunge_with_replies(&mut self, replies: &mut Vec<String>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        let Some(messages) = self.mailboxes.get_mut(&name) else {
            return;
        };
        let mut index = 0;
        while index < messages.len() {
            if messages[index].flags.contains(&Flag::Deleted) {
                messages.remove(index);
                replies.push(format!("* {} EXPUNGE", index + 1));
            } else {
                index += 1;
            }
        }
    }

    fn fetch(&mut self, args: &str, by_uid: bool, replies: &mut Vec<String>) -> ImapStatus {
        let fields = split_args(args);
        if fields.len() < 2 {
            return ImapStatus::Bad(String::from("FETCH needs a set and items"));
        }
        let items = parse_fetch_items(&fields[1..]);
        let indices = self.resolve_set(&fields[0], by_uid);
        if indices.is_empty() {
            return ImapStatus::Ok(String::from("FETCH completed"));
        }
        let selected = self.selected.clone().unwrap_or_default();
        let read_only = self.read_only;
        for index in indices {
            let Some(message) =
                self.mailboxes.get_mut(&selected).and_then(|messages| messages.get_mut(index))
            else {
                continue;
            };
            let mut parts = Vec::new();
            if by_uid || items.iter().any(|item| item == "UID") {
                parts.push(format!("UID {}", message.uid));
            }
            for item in &items {
                match item.as_str() {
                    "FLAGS" => parts.push(format!("FLAGS {}", message.flags_text())),
                    "UID" => {}
                    "RFC822.SIZE" => parts.push(format!("RFC822.SIZE {}", message.raw.len())),
                    "INTERNALDATE" => parts
                        .push(format!("INTERNALDATE \"{}\"", internal_date(message.internal_date))),
                    "BODY" | "BODY.PEEK" => parts.push(format!(
                        "BODY[] {{{}}}\r\n{}",
                        message.raw.len(),
                        String::from_utf8_lossy(&message.raw)
                    )),
                    "BODY[]" | "BODY.PEEK[]" => {
                        if !read_only && !item.contains("PEEK") {
                            message.flags.insert(Flag::Seen);
                        }
                        parts.push(format!(
                            "BODY[] {{{}}}\r\n{}",
                            message.raw.len(),
                            String::from_utf8_lossy(&message.raw)
                        ));
                    }
                    "BODY[HEADER]" | "BODY.PEEK[HEADER]" | "RFC822.HEADER" => {
                        if !read_only && !item.contains("PEEK") {
                            message.flags.insert(Flag::Seen);
                        }
                        let header = message.parsed().header_bytes;
                        parts.push(format!(
                            "BODY[HEADER] {{{}}}\r\n{}",
                            header.len(),
                            String::from_utf8_lossy(&header)
                        ));
                    }
                    "BODY[TEXT]" | "BODY.PEEK[TEXT]" | "RFC822.TEXT" => {
                        if !read_only && !item.contains("PEEK") {
                            message.flags.insert(Flag::Seen);
                        }
                        let body = message.parsed().body;
                        parts.push(format!(
                            "BODY[TEXT] {{{}}}\r\n{}",
                            body.len(),
                            String::from_utf8_lossy(&body)
                        ));
                    }
                    "RFC822" => {
                        if !read_only {
                            message.flags.insert(Flag::Seen);
                        }
                        parts.push(format!(
                            "RFC822 {{{}}}\r\n{}",
                            message.raw.len(),
                            String::from_utf8_lossy(&message.raw)
                        ));
                    }
                    other if other.starts_with("BODY[") => {
                        let section = other
                            .trim_start_matches("BODY.PEEK[")
                            .trim_start_matches("BODY[")
                            .trim_end_matches(']');
                        let text = match section {
                            "1" => message
                                .parsed()
                                .parts()
                                .first()
                                .map(|part| part.raw())
                                .unwrap_or_default(),
                            _ => message.raw.clone(),
                        };
                        parts.push(format!(
                            "{other} {{{}}}\r\n{}",
                            text.len(),
                            String::from_utf8_lossy(&text)
                        ));
                    }
                    _ => {}
                }
            }
            replies.push(format!("* {} FETCH ({})", index + 1, parts.join(" ")));
        }
        ImapStatus::Ok(String::from("FETCH completed"))
    }

    fn store(&mut self, args: &str, by_uid: bool, replies: &mut Vec<String>) -> ImapStatus {
        if self.read_only {
            return ImapStatus::No(String::from("mailbox is read-only"));
        }
        let fields = split_args(args);
        if fields.len() < 3 {
            return ImapStatus::Bad(String::from("STORE needs a set, an item and flags"));
        }
        let silent = fields[1].to_ascii_uppercase().ends_with(".SILENT");
        let operation = fields[1].to_ascii_uppercase().trim_end_matches(".SILENT").to_owned();
        let wanted = parse_flag_list(&fields[2..].join(" "));
        let indices = self.resolve_set(&fields[0], by_uid);
        let selected = self.selected.clone().unwrap_or_default();
        for index in indices {
            let Some(message) =
                self.mailboxes.get_mut(&selected).and_then(|messages| messages.get_mut(index))
            else {
                continue;
            };
            match operation.as_str() {
                "+FLAGS" => message.flags.extend(wanted.iter().copied()),
                "-FLAGS" => {
                    for flag in &wanted {
                        message.flags.remove(flag);
                    }
                }
                "FLAGS" => message.flags = wanted.clone(),
                _ => return ImapStatus::Bad(String::from("bad STORE item")),
            }
            if !silent {
                replies.push(format!(
                    "* {} FETCH (FLAGS {}{})",
                    index + 1,
                    message.flags_text(),
                    if by_uid { format!(" UID {}", message.uid) } else { String::new() }
                ));
            }
        }
        ImapStatus::Ok(String::from("STORE completed"))
    }

    fn search(&self, args: &str, by_uid: bool, replies: &mut Vec<String>) -> ImapStatus {
        let criteria = parse_search(args);
        let allowed_indices = if criteria.uids.is_empty() {
            None
        } else {
            let mut sets = criteria
                .uids
                .iter()
                .map(|set| self.resolve_set(set, true).into_iter().collect::<BTreeSet<_>>());
            let mut acc = sets.next().unwrap_or_default();
            for next in sets {
                acc.retain(|index| next.contains(index));
            }
            Some(acc)
        };
        let mut found = Vec::new();
        for (index, message) in self.selected_messages().iter().enumerate() {
            if allowed_indices.as_ref().is_some_and(|set| !set.contains(&index)) {
                continue;
            }
            if search_matches(message, &criteria) {
                found.push(if by_uid { message.uid.to_string() } else { (index + 1).to_string() });
            }
        }
        replies.push(format!(
            "* SEARCH{}",
            if found.is_empty() { String::new() } else { format!(" {}", found.join(" ")) }
        ));
        ImapStatus::Ok(String::from("SEARCH completed"))
    }

    fn copy(&mut self, args: &str) -> ImapStatus {
        let fields = split_args(args);
        if fields.len() < 2 {
            return ImapStatus::Bad(String::from("COPY needs a set and a mailbox"));
        }
        let indices = self.resolve_set(&fields[0], false);
        let selected = self.selected.clone().unwrap_or_default();
        let Some(source) = self.mailboxes.get(&selected) else {
            return ImapStatus::No(String::from("no mailbox selected"));
        };
        let copies: Vec<ImapMessage> =
            indices.into_iter().filter_map(|index| source.get(index).cloned()).collect();
        let target = self.mailboxes.entry(fields[1].clone()).or_default();
        let mut uid = target.iter().map(|message| message.uid).max().unwrap_or(0);
        for mut message in copies {
            uid += 1;
            message.uid = uid;
            target.push(message);
        }
        ImapStatus::Ok(String::from("COPY completed"))
    }

    fn uid(&mut self, args: &str, replies: &mut Vec<String>) -> ImapStatus {
        let (verb, rest) = match args.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb.to_ascii_uppercase(), rest.trim()),
            None => (args.to_ascii_uppercase(), ""),
        };
        match verb.as_str() {
            "FETCH" => self.fetch(rest, true, replies),
            "STORE" => self.store(rest, true, replies),
            "SEARCH" => self.search(rest, true, replies),
            _ => ImapStatus::Bad(String::from("unknown UID command")),
        }
    }

    fn resolve_set(&self, set: &str, by_uid: bool) -> Vec<usize> {
        let messages = self.selected_messages();
        let mut out = BTreeSet::new();
        for part in set.split(',') {
            let (start, end) = match part.split_once(':') {
                Some((start, end)) => (start, end),
                None => (part, part),
            };
            let start = resolve_number(start, messages, by_uid);
            let end = resolve_number(end, messages, by_uid);
            let (Some(start), Some(end)) = (start, end) else {
                continue;
            };
            let (low, high) = if start <= end { (start, end) } else { (end, start) };
            for (index, message) in messages.iter().enumerate() {
                let number = if by_uid { message.uid } else { index as u64 + 1 };
                if number >= low && number <= high {
                    out.insert(index);
                }
            }
        }
        out.into_iter().collect()
    }
}

enum ImapStatus {
    Ok(String),
    No(String),
    Bad(String),
    Continue(String),
}

fn resolve_number(text: &str, messages: &[ImapMessage], by_uid: bool) -> Option<u64> {
    if text == "*" {
        return Some(if by_uid {
            messages.iter().map(|message| message.uid).max().unwrap_or(0)
        } else {
            messages.len() as u64
        });
    }
    text.parse().ok()
}

fn unframe(data: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(data).into_owned();
    let mut out = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if out.ends_with(b"\r\n\r\n") {
        out.truncate(out.len() - 2);
    }
    out
}

/// Split IMAP arguments, keeping quoted strings and parenthesised lists.
pub fn split_args(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = args.chars().peekable();
    let mut quote = false;
    let mut depth = 0i32;
    let mut have = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if depth == 0 => {
                quote = !quote;
                have = true;
            }
            '\\' if quote => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '(' if !quote => {
                depth += 1;
                current.push(ch);
                have = true;
            }
            ')' if !quote => {
                depth = (depth - 1).max(0);
                current.push(ch);
            }
            ch if ch.is_whitespace() && !quote && depth == 0 => {
                if have {
                    out.push(std::mem::take(&mut current));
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
        out.push(current);
    }
    out
}

fn parse_fetch_items(fields: &[String]) -> Vec<String> {
    let joined = fields.join(" ");
    let inner = joined.trim().trim_start_matches('(').trim_end_matches(')');
    inner
        .split_whitespace()
        .map(|item| item.trim_end_matches(',').to_ascii_uppercase())
        .filter(|item| !item.is_empty())
        .collect()
}

fn parse_flag_list(text: &str) -> BTreeSetFlags {
    let mut out = BTreeSet::new();
    for word in text.split_whitespace() {
        let word = word.trim_matches(['(', ')']);
        if let Some(flag) = Flag::parse(word) {
            out.insert(flag);
        }
    }
    out
}

type BTreeSetFlags = BTreeSet<Flag>;

#[derive(Clone, Debug, Default)]
struct SearchCriteria {
    all: bool,
    seen: Option<bool>,
    deleted: Option<bool>,
    flagged: Option<bool>,
    answered: Option<bool>,
    draft: Option<bool>,
    headers: Vec<(String, String)>,
    body: Vec<String>,
    uids: Vec<String>,
}

fn parse_search(args: &str) -> SearchCriteria {
    let mut criteria = SearchCriteria::default();
    let mut words = args.split_whitespace().peekable();
    if words.peek().is_some_and(|word| word.eq_ignore_ascii_case("CHARSET")) {
        words.next();
        words.next();
    }
    while let Some(word) = words.next() {
        let upper = word.to_ascii_uppercase();
        match upper.as_str() {
            "ALL" => criteria.all = true,
            "SEEN" => criteria.seen = Some(true),
            "UNSEEN" => criteria.seen = Some(false),
            "DELETED" => criteria.deleted = Some(true),
            "UNDELETED" => criteria.deleted = Some(false),
            "FLAGGED" => criteria.flagged = Some(true),
            "UNFLAGGED" => criteria.flagged = Some(false),
            "ANSWERED" => criteria.answered = Some(true),
            "UNANSWERED" => criteria.answered = Some(false),
            "DRAFT" => criteria.draft = Some(true),
            "UNDRAFT" => criteria.draft = Some(false),
            "FROM" | "TO" | "CC" | "SUBJECT" => {
                if let Some(value) = words.next() {
                    criteria.headers.push((upper, unquote(value)));
                }
            }
            "BODY" | "TEXT" => {
                if let Some(value) = words.next() {
                    criteria.body.push(unquote(value));
                }
            }
            "UID" => {
                if let Some(value) = words.next() {
                    criteria.uids.push(value.to_owned());
                }
            }
            _ => {}
        }
    }
    criteria
}

fn search_matches(message: &ImapMessage, criteria: &SearchCriteria) -> bool {
    if let Some(seen) = criteria.seen
        && message.flags.contains(&Flag::Seen) != seen
    {
        return false;
    }
    if let Some(deleted) = criteria.deleted
        && message.flags.contains(&Flag::Deleted) != deleted
    {
        return false;
    }
    if let Some(flagged) = criteria.flagged
        && message.flags.contains(&Flag::Flagged) != flagged
    {
        return false;
    }
    if let Some(answered) = criteria.answered
        && message.flags.contains(&Flag::Answered) != answered
    {
        return false;
    }
    if let Some(draft) = criteria.draft
        && message.flags.contains(&Flag::Draft) != draft
    {
        return false;
    }
    let parsed = message.parsed();
    for (name, value) in &criteria.headers {
        let field = match name.as_str() {
            "FROM" => parsed.from(),
            "TO" => parsed.to(),
            "CC" => parsed.cc(),
            "SUBJECT" => parsed.subject(),
            _ => None,
        };
        if !field.unwrap_or_default().to_ascii_lowercase().contains(&value.to_ascii_lowercase()) {
            return false;
        }
    }
    let text = String::from_utf8_lossy(&parsed.body).to_ascii_lowercase();
    for value in &criteria.body {
        if !text.contains(&value.to_ascii_lowercase()) {
            return false;
        }
    }
    true
}

fn unquote(value: &str) -> String {
    value.trim_matches('"').to_owned()
}

fn glob_match(pattern: &str, text: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let mut parts = pattern.split('*');
    let Some(first) = parts.next() else {
        return pattern == text;
    };
    if !text.starts_with(first) {
        return false;
    }
    let mut at = first.len();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        match text[at..].find(part) {
            Some(offset) => at += offset + part.len(),
            None => return false,
        }
    }
    pattern.ends_with('*') || at == text.len()
}

fn internal_date(unix: i64) -> String {
    let (year, month, day, hour, minute, second, _) = civil_time(unix);
    format!(
        "{:02}-{}-{:04} {:02}:{:02}:{:02} +0000",
        day,
        MONTH_NAMES[(month - 1) as usize],
        year,
        hour,
        minute,
        second
    )
}

/// Serve one IMAP conversation.
pub fn serve<R: BufRead, W: Write, S: MailStore>(
    mut reader: R,
    mut writer: W,
    server: &mut ImapServer,
    _store: &mut S,
    _mailbox: &str,
) -> io::Result<()> {
    if server.state() == ImapState::Authenticated {
        writeln!(writer, "* PREAUTH r9 IMAP4rev1 server ready, user authenticated\r")?;
    } else {
        writeln!(writer, "* OK r9 IMAP4rev1 ready\r")?;
    }
    writer.flush()?;
    loop {
        if let Some(length) = server.pending_literal() {
            let mut data = vec![0u8; length];
            reader.read_exact(&mut data)?;
            let mut ending = [0u8; 2];
            let _ = reader.read_exact(&mut ending);
            for reply in server.feed_literal(&data) {
                writeln!(writer, "{reply}\r")?;
            }
            writer.flush()?;
            continue;
        }
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let replies = server.command(&line);
        for reply in replies {
            writeln!(writer, "{reply}\r")?;
        }
        writer.flush()?;
        if server.state() == ImapState::Logout {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test-only account; imap4d itself never checks a fixed password.
    struct OneAccount {
        user: &'static str,
        password: &'static str,
        boxes: Option<Mailboxes>,
    }

    impl OneAccount {
        fn new(user: &'static str, password: &'static str, boxes: Mailboxes) -> Self {
            Self { user, password, boxes: Some(boxes) }
        }
    }

    impl ImapAuth for OneAccount {
        fn login(&mut self, user: &str, password: &str) -> Result<Mailboxes, Refusal> {
            if user == self.user && password == self.password {
                self.boxes.take().ok_or_else(|| Refusal::new("used"))
            } else {
                Err(Refusal::new("LOGIN failed check"))
            }
        }
    }

    fn server() -> ImapServer {
        let inbox = vec![
            ImapMessage {
                raw: b"From: alice@example.com\r\nTo: bob@example.com\r\nSubject: hello\r\n\r\nfirst body\r\n".to_vec(),
                uid: 7,
                flags: BTreeSet::new(),
                internal_date: 1_136_214_245,
            },
            ImapMessage {
                raw: b"From: carol@example.com\r\nSubject: report\r\n\r\nsecond body\r\n".to_vec(),
                uid: 9,
                flags: BTreeSet::from([Flag::Seen]),
                internal_date: 1_136_214_245,
            },
        ];
        let mut boxes = BTreeMap::new();
        boxes.insert(String::from("INBOX"), inbox);
        boxes.insert(String::from("Archive"), Vec::new());
        ImapServer::new(Box::new(OneAccount::new("glenda", "secret", boxes)))
    }

    fn login(server: &mut ImapServer) {
        server.command("A1 LOGIN glenda secret");
    }

    #[test]
    fn login_and_state_transitions() {
        let mut server = self::server();
        assert!(server.command("A1 SELECT INBOX")[0].contains("BAD"));
        assert!(server.command("A1 LOGIN wrong secret")[0].contains("NO"));
        assert!(server.command("A1 LOGIN glenda secret")[0].starts_with("A1 OK"));
        assert_eq!(server.state(), ImapState::Authenticated);
        let select = server.command("A2 SELECT INBOX");
        assert!(select.iter().any(|line| line.contains("2 EXISTS")));
        assert!(select.iter().any(|line| line.contains("UIDNEXT 10")));
        assert_eq!(server.state(), ImapState::Selected);
        assert_eq!(server.selected(), Some("INBOX"));
        let logout = server.command("A3 LOGOUT");
        assert!(logout.iter().any(|line| line.contains("* BYE")));
        assert_eq!(server.state(), ImapState::Logout);
    }

    #[test]
    fn fetch_and_store_flags() {
        let mut server = self::server();
        login(&mut server);
        server.command("A2 SELECT INBOX");
        let fetch = server.command("A3 FETCH 1 (FLAGS UID RFC822.SIZE BODY.PEEK[TEXT])");
        let joined = fetch.join("\n");
        assert!(joined.contains("UID 7"));
        assert!(joined.contains("RFC822.SIZE "));
        assert!(joined.contains("first body"));
        assert!(server.mailbox("INBOX").unwrap()[0].flags.is_empty());
        let store = server.command("A4 STORE 1 +FLAGS (\\Seen \\Flagged)");
        assert!(store.iter().any(|line| line.contains("\\Seen")));
        assert!(server.mailbox("INBOX").unwrap()[0].flags.contains(&Flag::Seen));
        let uid_fetch = server.command("A5 UID FETCH 9 (FLAGS)");
        assert!(uid_fetch.iter().any(|line| line.contains("UID 9")));
        let remove = server.command("A6 STORE 1 -FLAGS (\\Flagged)");
        assert!(remove.iter().any(|line| line.contains("FLAGS")));
        assert!(!server.mailbox("INBOX").unwrap()[0].flags.contains(&Flag::Flagged));
    }

    #[test]
    fn search_uid_and_expunge() {
        let mut server = self::server();
        login(&mut server);
        server.command("A2 SELECT INBOX");
        let unseen = server.command("A3 SEARCH UNSEEN");
        assert_eq!(unseen[0], "* SEARCH 1");
        let from = server.command("A4 SEARCH FROM carol");
        assert_eq_search(&from, "2");
        let subject = server.command("A5 UID SEARCH SUBJECT hello");
        assert_eq_search(&subject, "7");
        let uid_seq = server.command("A5B SEARCH UID 9");
        assert_eq_search(&uid_seq, "2");
        let uid_range = server.command("A5C UID SEARCH UID 8:*");
        assert_eq_search(&uid_range, "9");
        let uid_and_flag = server.command("A5D UID SEARCH UID 7,9 UNSEEN");
        assert_eq_search(&uid_and_flag, "7");
        let uid_intersect = server.command("A5E UID SEARCH UID 7:9 UID 9");
        assert_eq_search(&uid_intersect, "9");
        let uid_miss = server.command("A5F UID SEARCH UID 99");
        assert_eq!(uid_miss[0], "* SEARCH");
        server.command("A6 STORE 1 +FLAGS (\\Deleted)");
        let expunge = server.command("A7 EXPUNGE");
        assert!(expunge.iter().any(|line| line.contains("* 1 EXPUNGE")));
        assert_eq!(server.mailbox("INBOX").unwrap().len(), 1);
        assert_eq!(server.mailbox("INBOX").unwrap()[0].uid, 9);
    }

    fn assert_eq_search(lines: &[String], want: &str) {
        assert!(lines.iter().any(|line| line == &format!("* SEARCH {want}")), "{lines:?}");
    }

    #[test]
    fn list_status_create_and_append() {
        let mut server = self::server();
        login(&mut server);
        let list = server.command("A2 LIST \"\" *");
        assert!(list.iter().any(|line| line.contains("\"INBOX\"")));
        assert!(list.iter().any(|line| line.contains("\"Archive\"")));
        let status = server.command("A3 STATUS INBOX (MESSAGES UIDNEXT UNSEEN)");
        assert!(status[0].contains("MESSAGES 2"));
        assert!(status[0].contains("UIDNEXT 10"));
        assert!(status[0].contains("UNSEEN 1"));
        assert!(server.command("A4 CREATE Projects")[0].starts_with("A4 OK"));
        assert!(server.command("A5 APPEND Projects {17}")[0].starts_with("+ Ready"));
        let result = server.feed_literal(b"Subject: x\r\n\r\nabc");
        assert!(result[0].contains("OK"));
        assert_eq!(server.mailbox("Projects").unwrap().len(), 1);
        assert!(server.command("A6 DELETE INBOX")[0].contains("NO"));
        assert!(server.command("A7 RENAME Archive Old")[0].starts_with("A7 OK"));
    }

    #[test]
    fn tagged_errors_and_sequence_sets() {
        let mut server = self::server();
        login(&mut server);
        server.command("A2 SELECT INBOX");
        let bad = server.command("A3 FROB");
        assert!(bad[0].contains("BAD"));
        let fetch = server.command("A4 FETCH 1:2 (UID)");
        assert!(fetch.iter().any(|line| line.contains("* 1 FETCH (UID 7)")));
        assert!(fetch.iter().any(|line| line.contains("* 2 FETCH (UID 9)")));
        let empty = server.command("A5 FETCH 99 (UID)");
        assert_eq!(empty[0], "A5 OK FETCH completed");
        let all = server.command("A6 SEARCH ALL");
        assert_eq_search(&all, "1 2");
    }

    #[test]
    fn expunge_multiple_deleted_messages_and_examine_readonly_and_append_cap() {
        let inbox: Vec<ImapMessage> = (1..=3u64)
            .map(|uid| ImapMessage {
                raw: format!("Subject: m{uid}\r\n\r\nbody\r\n").into_bytes(),
                uid,
                flags: BTreeSet::from([Flag::Deleted]),
                internal_date: 1_136_214_245,
            })
            .collect();
        let mut boxes = BTreeMap::new();
        boxes.insert(String::from("INBOX"), inbox);
        let mut server = ImapServer::new(Box::new(OneAccount::new("glenda", "secret", boxes)));
        login(&mut server);

        // 1. EXAMINE is read-only: STORE and EXPUNGE must be refused.
        assert!(server.command("A2 EXAMINE INBOX").last().unwrap().contains("READ-ONLY"));
        assert!(server.command("A3 STORE 1 +FLAGS (\\Seen)")[0].contains("NO"));
        assert!(server.command("A4 EXPUNGE")[0].contains("NO"));
        assert_eq!(server.mailbox("INBOX").unwrap().len(), 3);

        // 2. SELECT + EXPUNGE of 3 deleted messages must not underflow and must emit * 1 EXPUNGE x3.
        assert!(server.command("A5 SELECT INBOX").last().unwrap().contains("READ-WRITE"));
        let expunge = server.command("A6 EXPUNGE");
        assert_eq!(expunge.iter().filter(|l| l.as_str() == "* 1 EXPUNGE").count(), 3, "{expunge:?}");
        assert!(server.mailbox("INBOX").unwrap().is_empty());

        // 3. Oversized APPEND literal must be refused before allocation.
        let huge = server.command("A7 APPEND INBOX {1073741824}");
        assert!(huge[0].contains("NO") || huge[0].contains("BAD"), "{huge:?}");
        assert!(server.pending_literal().is_none());
    }
}
