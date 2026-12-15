//! Message stores: Plan 9 `mbox` files and an in-memory store for tests,
//! shared by local delivery, `nedmail`, POP3 and IMAP.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use upas::rfc5322::Mbox;

use crate::util::{from_line, now_unix};

/// A message flag, in IMAP's vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Flag {
    /// `\Seen`.
    Seen,
    /// `\Answered`.
    Answered,
    /// `\Flagged`.
    Flagged,
    /// `\Deleted`.
    Deleted,
    /// `\Draft`.
    Draft,
    /// `\Recent`.
    Recent,
}

impl Flag {
    /// The IMAP name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Seen => "\\Seen",
            Self::Answered => "\\Answered",
            Self::Flagged => "\\Flagged",
            Self::Deleted => "\\Deleted",
            Self::Draft => "\\Draft",
            Self::Recent => "\\Recent",
        }
    }

    /// Parse an IMAP flag name, case-insensitively.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "\\seen" => Self::Seen,
            "\\answered" => Self::Answered,
            "\\flagged" => Self::Flagged,
            "\\deleted" => Self::Deleted,
            "\\draft" => Self::Draft,
            "\\recent" => Self::Recent,
            _ => return None,
        })
    }

    /// Every flag, in IMAP's order.
    pub fn all() -> [Self; 5] {
        [Self::Seen, Self::Answered, Self::Flagged, Self::Deleted, Self::Draft]
    }
}

/// A message held by a store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMessage {
    /// The parsed `From ` separator, without its newline.
    pub from_line: String,
    /// The RFC 5322 message.
    pub raw: Vec<u8>,
    /// Its flags.
    pub flags: BTreeSet<Flag>,
    /// A stable UID within the mailbox.
    pub uid: u64,
    /// Arrival time, Unix seconds.
    pub internal_date: i64,
}

impl StoredMessage {
    /// A message with no flags.
    pub fn new(from_line: impl Into<String>, raw: Vec<u8>, uid: u64) -> Self {
        Self {
            from_line: from_line.into(),
            raw,
            flags: BTreeSet::new(),
            uid,
            internal_date: now_unix(),
        }
    }

    /// The lines of the message with CRLF endings, as POP3 and IMAP want.
    pub fn crlf(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.raw.len() + 32);
        for line in self.raw.split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        // split leaves an empty final element for a trailing newline.
        if self.raw.ends_with(b"\n") {
            out.truncate(out.len().saturating_sub(2));
        }
        out
    }

    /// The message size in octets, as SMTP counts it.
    pub fn size(&self) -> usize {
        self.raw.len()
    }
}

/// A mailbox store.
pub trait MailStore {
    /// Every mailbox name.
    fn mailboxes(&mut self) -> io::Result<Vec<String>>;
    /// The messages of one mailbox, in file order.
    fn messages(&mut self, mailbox: &str) -> io::Result<Vec<StoredMessage>>;
    /// Append a message and answer its index.
    fn append(&mut self, mailbox: &str, from: &str, raw: &[u8]) -> io::Result<usize>;
    /// Remove one message.
    fn remove(&mut self, mailbox: &str, index: usize) -> io::Result<()>;
    /// Replace the flags of one message.
    fn set_flags(&mut self, mailbox: &str, index: usize, flags: BTreeSet<Flag>) -> io::Result<()>;
    /// Create a mailbox directory.
    fn create(&mut self, _mailbox: &str) -> io::Result<()> {
        Ok(())
    }
}

/// An in-memory store.
#[derive(Clone, Debug, Default)]
pub struct MemMailStore {
    boxes: BTreeMap<String, Vec<StoredMessage>>,
    next_uid: u64,
}

impl MemMailStore {
    /// An empty store.
    pub fn new() -> Self {
        Self { boxes: BTreeMap::new(), next_uid: 1 }
    }

    /// Add a pre-built message.
    pub fn push(&mut self, mailbox: &str, mut message: StoredMessage) {
        if message.uid == 0 {
            message.uid = self.next_uid;
            self.next_uid += 1;
        } else {
            self.next_uid = self.next_uid.max(message.uid + 1);
        }
        self.boxes.entry(mailbox.to_owned()).or_default().push(message);
    }
}

impl MailStore for MemMailStore {
    fn mailboxes(&mut self) -> io::Result<Vec<String>> {
        Ok(self.boxes.keys().cloned().collect())
    }

    fn messages(&mut self, mailbox: &str) -> io::Result<Vec<StoredMessage>> {
        Ok(self.boxes.get(mailbox).cloned().unwrap_or_default())
    }

    fn append(&mut self, mailbox: &str, from: &str, raw: &[u8]) -> io::Result<usize> {
        let uid = self.next_uid;
        self.next_uid += 1;
        let message = StoredMessage::new(from, raw.to_vec(), uid);
        let list = self.boxes.entry(mailbox.to_owned()).or_default();
        list.push(message);
        Ok(list.len() - 1)
    }

    fn remove(&mut self, mailbox: &str, index: usize) -> io::Result<()> {
        let list = self.boxes.get_mut(mailbox).ok_or_else(|| not_found(mailbox))?;
        if index >= list.len() {
            return Err(not_found(mailbox));
        }
        list.remove(index);
        Ok(())
    }

    fn set_flags(&mut self, mailbox: &str, index: usize, flags: BTreeSet<Flag>) -> io::Result<()> {
        let list = self.boxes.get_mut(mailbox).ok_or_else(|| not_found(mailbox))?;
        let message = list.get_mut(index).ok_or_else(|| not_found(mailbox))?;
        message.flags = flags;
        Ok(())
    }

    fn create(&mut self, mailbox: &str) -> io::Result<()> {
        self.boxes.entry(mailbox.to_owned()).or_default();
        Ok(())
    }
}

/// A Plan 9 mailbox tree: `root/<mailbox>/mbox`.
#[derive(Clone, Debug)]
pub struct FileMailStore {
    root: PathBuf,
}

impl FileMailStore {
    /// A store rooted at a mail box directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The `mbox` path for a mailbox.
    pub fn mbox_path(&self, mailbox: &str) -> io::Result<PathBuf> {
        if !valid_mailbox(mailbox) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad mailbox name"));
        }
        Ok(self.root.join(mailbox).join("mbox"))
    }

    fn read_mbox(&self, mailbox: &str) -> io::Result<Vec<StoredMessage>> {
        let path = self.mbox_path(mailbox)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mbox = Mbox::parse(&bytes);
        let mut uid = 1;
        Ok(mbox
            .messages
            .into_iter()
            .map(|message| {
                let stored = StoredMessage::new(message.from_line, message.message.raw(), uid);
                uid += 1;
                stored
            })
            .collect())
    }

    fn write_mbox(&self, mailbox: &str, messages: &[StoredMessage]) -> io::Result<()> {
        let path = self.mbox_path(mailbox)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("tmp");
        {
            let mut file = fs::File::create(&temp)?;
            for message in messages {
                let from = if message.from_line.is_empty() {
                    String::from("From MAILER-DAEMON")
                } else {
                    message.from_line.clone()
                };
                writeln!(file, "{from}")?;
                file.write_all(&message.raw)?;
                if !message.raw.ends_with(b"\n") {
                    file.write_all(b"\n")?;
                }
            }
            file.sync_all()?;
        }
        fs::rename(&temp, &path)
    }
}

impl MailStore for FileMailStore {
    fn mailboxes(&mut self) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Some(name) = entry.file_name().to_str()
            {
                out.push(name.to_owned());
            }
        }
        out.sort();
        Ok(out)
    }

    fn messages(&mut self, mailbox: &str) -> io::Result<Vec<StoredMessage>> {
        self.read_mbox(mailbox)
    }

    fn append(&mut self, mailbox: &str, from: &str, raw: &[u8]) -> io::Result<usize> {
        let path = self.mbox_path(mailbox)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let lock = path.with_extension("lock");
        let mut held = None;
        for _ in 0..100 {
            match OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(file) => {
                    held = Some(file);
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        }
        let Some(mut lock_file) = held else {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "mailbox is locked"));
        };
        let result = (|| {
            let existing = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(error),
            };
            let count = Mbox::parse(&existing).messages.len();
            let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
            writeln!(file, "{from}")?;
            file.write_all(raw)?;
            if !raw.ends_with(b"\n") {
                file.write_all(b"\n")?;
            }
            file.flush()?;
            Ok(count)
        })();
        let _ = lock_file.flush();
        drop(lock_file);
        let _ = fs::remove_file(&lock);
        result
    }

    fn remove(&mut self, mailbox: &str, index: usize) -> io::Result<()> {
        let mut messages = self.read_mbox(mailbox)?;
        if index >= messages.len() {
            return Err(not_found(mailbox));
        }
        messages.remove(index);
        self.write_mbox(mailbox, &messages)
    }

    fn set_flags(
        &mut self,
        _mailbox: &str,
        _index: usize,
        _flags: BTreeSet<Flag>,
    ) -> io::Result<()> {
        // mbox carries no flags; IMAP keeps them for the session.
        Ok(())
    }

    fn create(&mut self, mailbox: &str) -> io::Result<()> {
        let path = self.mbox_path(mailbox)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        OpenOptions::new().create(true).append(true).open(path)?;
        Ok(())
    }
}

fn valid_mailbox(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 128
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
}

fn not_found(mailbox: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("no such message in {mailbox}"))
}

/// A `From ` separator for a sender.
pub fn separator(sender: &str) -> String {
    from_line(sender, now_unix())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDir;

    #[test]
    fn memory_store_appends_removes_and_flags() {
        let mut store = MemMailStore::new();
        let first = store.append("glenda", "From a@b", b"Subject: one\n\nbody\n").unwrap();
        let second = store.append("glenda", "From c@d", b"Subject: two\n\nbody\n").unwrap();
        assert_eq!((first, second), (0, 1));
        let messages = store.messages("glenda").unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!((messages[0].uid, messages[1].uid), (1, 2));
        let mut flags = BTreeSet::new();
        flags.insert(Flag::Seen);
        store.set_flags("glenda", 0, flags).unwrap();
        assert!(store.messages("glenda").unwrap()[0].flags.contains(&Flag::Seen));
        store.remove("glenda", 0).unwrap();
        assert_eq!(store.messages("glenda").unwrap().len(), 1);
        assert!(store.remove("glenda", 1).is_err());
    }

    #[test]
    fn file_store_writes_plan9_mbox() {
        let dir = TempDir::new("mbox").unwrap();
        let mut store = FileMailStore::new(dir.path());
        let index = store
            .append(
                "glenda",
                "From alice@example.com Mon Jan  2 15:04:05 2006",
                b"Subject: hi\n\nbody\n",
            )
            .unwrap();
        assert_eq!(index, 0);
        let path = store.mbox_path("glenda").unwrap();
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
        assert!(text.starts_with("From alice@example.com"));
        assert!(text.contains("Subject: hi"));
        let messages = store.messages("glenda").unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].uid, 1);
        store.append("glenda", "From bob@example.com", b"Subject: second\n\nbody\n").unwrap();
        assert_eq!(store.messages("glenda").unwrap().len(), 2);
        store.remove("glenda", 0).unwrap();
        let messages = store.messages("glenda").unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq_subject(&messages[0], "second");
        assert!(store.mbox_path("../escape").is_err());
        assert!(store.mbox_path("..").is_err());
        assert!(store.mbox_path(".").is_err());
        assert_eq!(store.mailboxes().unwrap(), vec![String::from("glenda")]);
    }

    fn assert_eq_subject(message: &StoredMessage, want: &str) {
        let parsed = upas::Message::parse(&message.raw);
        assert_eq!(parsed.subject().as_deref(), Some(want));
    }

    #[test]
    fn crlf_framing_is_stable() {
        let message = StoredMessage::new("From a", b"Subject: x\n\nline\n".to_vec(), 1);
        assert_eq!(message.crlf(), b"Subject: x\r\n\r\nline\r\n");
        let no_newline = StoredMessage::new("From a", b"Subject: x\n\nline".to_vec(), 1);
        assert_eq!(no_newline.crlf(), b"Subject: x\r\n\r\nline\r\n");
    }
}
