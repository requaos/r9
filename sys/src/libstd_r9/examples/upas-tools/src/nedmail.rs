//! `upas/ned/nedmail`: the Plan 9 mail reader, scriptable over a mailbox.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::mbox::{MailStore, StoredMessage};
use crate::send::CommandRunner;
use crate::util::{format_rfc5322_date, now_unix, shell_quote};

/// One parsed range of message numbers (zero-based).
pub fn parse_range(spec: &str, current: usize, count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let mut out = BTreeSet::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part == "*" {
            out.extend(0..count);
            continue;
        }
        let (start, end) = match part.split_once('-') {
            Some((start, end)) => (start.trim(), end.trim()),
            None => (part, part),
        };
        let start = resolve_number(start, current, count);
        let end = resolve_number(end, current, count);
        let (Some(start), Some(end)) = (start, end) else {
            continue;
        };
        let (low, high) = if start <= end { (start, end) } else { (end, start) };
        out.extend(low..=high.min(count - 1));
    }
    out.into_iter().collect()
}

fn resolve_number(text: &str, current: usize, count: usize) -> Option<usize> {
    match text {
        "." => Some(current.min(count - 1)),
        "$" => Some(count - 1),
        "^" => Some(0),
        "" => Some(current.min(count - 1)),
        _ => text.parse::<usize>().ok().and_then(|number| number.checked_sub(1)),
    }
}

/// The reader's state.
pub struct Nedmail {
    messages: Vec<StoredMessage>,
    current: usize,
    deleted: BTreeSet<usize>,
    quit: bool,
    runner: Box<dyn CommandRunner>,
    drafts: Vec<Vec<u8>>,
    mailbox: String,
}

impl Nedmail {
    /// A reader over the messages of a mailbox.
    pub fn new(mailbox: impl Into<String>, messages: Vec<StoredMessage>) -> Self {
        Self {
            messages,
            current: 0,
            deleted: BTreeSet::new(),
            quit: false,
            runner: Box::new(crate::send::ProcessRunner),
            drafts: Vec::new(),
            mailbox: mailbox.into(),
        }
    }

    /// A reader with a command runner (for scripts and tests).
    pub fn with_runner(
        mailbox: impl Into<String>,
        messages: Vec<StoredMessage>,
        runner: Box<dyn CommandRunner>,
    ) -> Self {
        let mut reader = Self::new(mailbox, messages);
        reader.runner = runner;
        reader
    }

    /// The mailbox name.
    pub fn mailbox(&self) -> &str {
        &self.mailbox
    }

    /// The messages.
    pub fn messages(&self) -> &[StoredMessage] {
        &self.messages
    }

    /// The current message index.
    pub fn current(&self) -> usize {
        self.current
    }

    /// Whether `q` has been seen.
    pub fn quitting(&self) -> bool {
        self.quit
    }

    /// Messages composed by `m` and `r`.
    pub fn drafts(&self) -> &[Vec<u8>] {
        &self.drafts
    }

    /// Deleted message indices.
    pub fn deleted(&self) -> Vec<usize> {
        self.deleted.iter().copied().collect()
    }

    /// Apply the deletions to a store: highest index first.
    pub fn commit<S: MailStore>(&self, store: &mut S) -> std::io::Result<usize> {
        let mut removed = 0;
        let mut indices = self.deleted.iter().copied().collect::<Vec<_>>();
        indices.sort_unstable_by(|a, b| b.cmp(a));
        for index in indices {
            store.remove(&self.mailbox, index)?;
            removed += 1;
        }
        Ok(removed)
    }

    /// Execute one command line and answer the lines to print.
    pub fn execute(&mut self, line: &str) -> Vec<String> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return Vec::new();
        }
        let (verb, rest) = match line.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim()),
            None => (line, ""),
        };
        match verb {
            "h" | "headers" => self.headers(rest),
            "p" | "print" => self.print(rest),
            "n" | "next" | "+" => self.step(1),
            "-" | "prev" => self.step(-1),
            "d" | "delete" => self.mark(rest, true),
            "u" | "undelete" => self.mark(rest, false),
            "m" | "mail" => self.compose(rest),
            "r" | "reply" => self.reply(rest),
            "s" | "save" => self.save(rest),
            "w" | "write" => self.write(rest),
            "!" => self.shell(rest),
            "|" => self.pipe(rest),
            "q" | "quit" => {
                self.quit = true;
                vec![format!("quitting; {} messages deleted", self.deleted.len())]
            }
            "x" | "exit" => {
                self.deleted.clear();
                self.quit = true;
                vec![String::from("exiting without changes")]
            }
            "?" | "help" => vec![
                String::from("h [range]  headers"),
                String::from("p [range]  print"),
                String::from("n, +, -    next, previous"),
                String::from("d [range]  delete; u [range] undelete"),
                String::from("m addr     compose; r [range] reply"),
                String::from("s file     save; w file write; |cmd pipe; !cmd shell"),
                String::from("q quit; x exit"),
            ],
            _ => vec![format!("unknown command: {verb}")],
        }
    }

    /// Run a script of one command per line.
    pub fn run_script(&mut self, script: &str) -> Vec<String> {
        let mut out = Vec::new();
        for line in script.lines() {
            out.extend(self.execute(line));
        }
        out
    }

    fn selected(&self, spec: &str) -> Vec<usize> {
        if self.messages.is_empty() {
            return Vec::new();
        }
        let spec = if spec.is_empty() { "." } else { spec };
        parse_range(spec, self.current, self.messages.len())
    }

    fn headers(&self, spec: &str) -> Vec<String> {
        let indices = self.selected(spec);
        let mut out = Vec::new();
        for index in indices {
            let message = &self.messages[index];
            let parsed = upas::Message::parse(&message.raw);
            let marker = if self.deleted.contains(&index) { 'D' } else { ' ' };
            out.push(format!(
                "{marker}{:>4} {:<45} {}",
                index + 1,
                truncate(&parsed.subject().unwrap_or_default(), 43),
                parsed.from().unwrap_or_default()
            ));
        }
        if out.is_empty() {
            out.push(String::from("no messages"));
        }
        out
    }

    fn print(&mut self, spec: &str) -> Vec<String> {
        let indices = self.selected(spec);
        let mut out = Vec::new();
        for index in indices {
            self.current = index;
            let message = &self.messages[index];
            out.push(message.from_line.clone());
            out.extend(String::from_utf8_lossy(&message.raw).lines().map(str::to_owned));
        }
        if out.is_empty() {
            out.push(String::from("no messages"));
        }
        out
    }

    fn step(&mut self, delta: isize) -> Vec<String> {
        if self.messages.is_empty() {
            return vec![String::from("no messages")];
        }
        let next = self.current as isize + delta;
        self.current = next.clamp(0, self.messages.len() as isize - 1) as usize;
        self.headers(".")
    }

    fn mark(&mut self, spec: &str, deleted: bool) -> Vec<String> {
        let indices = self.selected(spec);
        let mut out = Vec::new();
        for index in indices {
            if deleted {
                self.deleted.insert(index);
            } else {
                self.deleted.remove(&index);
            }
            out.push(format!(
                "message {} {}",
                index + 1,
                if deleted { "deleted" } else { "undeleted" }
            ));
        }
        out
    }

    fn compose(&mut self, rest: &str) -> Vec<String> {
        let fields = crate::rewrite::split_fields(rest);
        let Some(to) = fields.first() else {
            return vec![String::from("usage: m address [subject]")];
        };
        let subject = fields.get(1..).map(|rest| rest.join(" ")).unwrap_or_default();
        let mut builder = crate::marshal::MessageBuilder::new("me")
            .to(to.clone())
            .subject(subject)
            .body(Vec::new());
        builder.date = Some(now_unix());
        self.drafts.push(builder.build());
        vec![format!("composed message to {to}")]
    }

    fn reply(&mut self, spec: &str) -> Vec<String> {
        let indices = if spec.is_empty() { self.selected(".") } else { self.selected(spec) };
        let Some(&index) = indices.first() else {
            return vec![String::from("no message to reply to")];
        };
        let original = &self.messages[index];
        let parsed = upas::Message::parse(&original.raw);
        let from = parsed.from().unwrap_or_default();
        let subject = parsed.subject().unwrap_or_default();
        let date = parsed.date().unwrap_or_default();
        let quoted: String = String::from_utf8_lossy(&parsed.body)
            .lines()
            .map(|line| format!("> {line}\n"))
            .collect();
        let body = format!("On {date}, {from} wrote:\n{quoted}");
        let mut builder = crate::marshal::MessageBuilder::new("me")
            .to(from.clone())
            .subject(format!("Re: {subject}"))
            .body(body.into_bytes());
        builder.date = Some(now_unix());
        if let Some(id) = parsed.message_id() {
            builder.extra_headers.push((String::from("In-Reply-To"), format!("<{id}>")));
        }
        self.drafts.push(builder.build());
        vec![format!("composed reply to {from}")]
    }

    fn save(&mut self, rest: &str) -> Vec<String> {
        let Some(path) = crate::rewrite::split_fields(rest).first().cloned() else {
            return vec![String::from("save needs a file")];
        };
        self.write_to(&path, false)
    }

    fn write(&mut self, rest: &str) -> Vec<String> {
        let Some(path) = crate::rewrite::split_fields(rest).first().cloned() else {
            return vec![String::from("write needs a file")];
        };
        self.write_to(&path, true)
    }

    fn write_to(&self, path: &str, plain: bool) -> Vec<String> {
        let mut data = Vec::new();
        for (index, message) in self.messages.iter().enumerate() {
            if self.deleted.contains(&index) {
                continue;
            }
            if !plain {
                data.extend_from_slice(message.from_line.as_bytes());
                data.push(b'\n');
            }
            data.extend_from_slice(&message.raw);
            if !message.raw.ends_with(b"\n") {
                data.push(b'\n');
            }
        }
        match fs::write(Path::new(path), &data) {
            Ok(()) => vec![format!(
                "saved {} messages to {path}",
                self.messages.len() - self.deleted.len()
            )],
            Err(error) => vec![format!("save failed: {error}")],
        }
    }

    fn shell(&mut self, command: &str) -> Vec<String> {
        match self.runner.run(command, b"") {
            Ok(()) => vec![format!("!{command}: ok")],
            Err(error) => vec![format!("!{command}: {error}")],
        }
    }

    fn pipe(&mut self, command: &str) -> Vec<String> {
        let mut data = Vec::new();
        for (index, message) in self.messages.iter().enumerate() {
            if self.deleted.contains(&index) {
                continue;
            }
            data.extend_from_slice(&message.raw);
            if !message.raw.ends_with(b"\n") {
                data.push(b'\n');
            }
        }
        match self.runner.run(command, &data) {
            Ok(()) => vec![format!("piped to {command}")],
            Err(error) => vec![format!("pipe failed: {error}")],
        }
    }

    /// A command line that would send a draft through `marshal`.
    pub fn send_hint(draft: usize) -> String {
        format!("upas-tools marshal < draft.{draft} | upas-tools send {}", shell_quote("recipient"))
    }
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Format a date for a saved message.
pub fn formatted_date(message: &StoredMessage) -> String {
    let parsed = upas::Message::parse(&message.raw);
    parsed
        .date_parsed()
        .map(|date| {
            format!(
                "{:02}-{}-{:04} {:02}:{:02}:{:02}",
                date.day, date.month, date.year, date.hour, date.minute, date.second
            )
        })
        .unwrap_or_else(|| format_rfc5322_date(message.internal_date))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbox::MemMailStore;

    fn messages() -> Vec<StoredMessage> {
        vec![
            StoredMessage::new(
                "From alice@example.com Mon Jan  2 15:04:05 2006",
                b"From: alice@example.com\r\nSubject: first\r\nDate: Mon, 2 Jan 2006 15:04:05 -0700\r\n\r\nbody one\r\n".to_vec(),
                1,
            ),
            StoredMessage::new(
                "From bob@example.com Tue Jan  3 15:04:05 2006",
                b"From: bob@example.com\r\nSubject: second\r\nDate: Tue, 3 Jan 2006 15:04:05 -0700\r\n\r\nbody two\r\n".to_vec(),
                2,
            ),
        ]
    }

    struct NoRunner;

    impl CommandRunner for NoRunner {
        fn run(&mut self, _command: &str, _input: &[u8]) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn ranges_cover_dot_dollar_lists_and_ranges() {
        assert_eq!(parse_range(".", 0, 3), vec![0]);
        assert_eq!(parse_range("$", 0, 3), vec![2]);
        assert_eq!(parse_range("1-2", 0, 3), vec![0, 1]);
        assert_eq!(parse_range("3,1", 0, 3), vec![0, 2]);
        assert_eq!(parse_range("*", 0, 3), vec![0, 1, 2]);
        assert!(parse_range("x", 0, 3).is_empty());
        assert!(parse_range("*", 0, 0).is_empty());
    }

    #[test]
    fn headers_print_and_navigation() {
        let mut reader = Nedmail::with_runner("INBOX", messages(), Box::new(NoRunner));
        let headers = reader.run_script("h\np 2");
        assert!(headers[0].contains("first"));
        assert!(headers.iter().any(|line| line.contains("second")));
        assert!(headers.iter().any(|line| line.contains("body two")));
        assert_eq_current(&reader, 1);
        let next = reader.execute("n");
        assert!(next[0].contains("second"));
        reader.execute("-");
        assert_eq_current(&reader, 0);
    }

    fn assert_eq_current(reader: &Nedmail, want: usize) {
        assert_eq!(reader.current(), want);
    }

    #[test]
    fn delete_and_commit_changes_the_store() {
        let mut store = MemMailStore::new();
        store.append("INBOX", "From a", b"Subject: one\n\nbody\n").unwrap();
        store.append("INBOX", "From b", b"Subject: two\n\nbody\n").unwrap();
        let snapshot = store.messages("INBOX").unwrap();
        let mut reader = Nedmail::with_runner("INBOX", snapshot, Box::new(NoRunner));
        let out = reader.run_script("d 1\nu 1\nd 1\nq");
        assert!(out.iter().any(|line| line.contains("deleted")));
        assert!(reader.quitting());
        assert_eq!(reader.deleted(), vec![0]);
        let removed = reader.commit(&mut store).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(store.messages("INBOX").unwrap().len(), 1);
        assert_eq!(
            upas::Message::parse(&store.messages("INBOX").unwrap()[0].raw).subject().as_deref(),
            Some("two")
        );
    }

    #[test]
    fn compose_reply_save_and_pipe() {
        let dir = crate::util::TempDir::new("ned").unwrap();
        let path = dir.join("saved");
        let mut reader = Nedmail::with_runner("INBOX", messages(), Box::new(NoRunner));
        reader.run_script("m bob@example.com lunch\nr 1");
        assert_eq!(reader.drafts().len(), 2);
        let first = upas::Message::parse(&reader.drafts()[0]);
        assert_eq!(first.to_addresses()[0].address, "bob@example.com");
        assert_eq!(first.subject().as_deref(), Some("lunch"));
        let reply = upas::Message::parse(&reader.drafts()[1]);
        assert_eq!(reply.subject().as_deref(), Some("Re: first"));
        assert_eq!(reply.to_addresses()[0].address, "alice@example.com");
        assert!(String::from_utf8_lossy(&reply.body).contains("> body one"));
        reader.execute(&format!("s {}", path.display()));
        let saved = fs::read(&path).unwrap();
        assert!(String::from_utf8_lossy(&saved).contains("Subject: first"));
        let piped = reader.execute("| cat");
        assert!(piped[0].contains("piped"));
        let shell = reader.execute("! true");
        assert!(shell[0].contains("ok"));
    }

    #[test]
    fn unknown_commands_and_help() {
        let mut reader = Nedmail::with_runner("INBOX", messages(), Box::new(NoRunner));
        assert!(reader.execute("frobnicate")[0].contains("unknown"));
        assert!(reader.execute("?").len() > 3);
        assert!(reader.execute("x")[0].contains("exiting"));
        assert!(reader.deleted().is_empty());
    }
}
