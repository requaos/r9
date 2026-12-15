//! The upas spool: `upas/q/qer` writes a queued message and `upas/q/runq`
//! retries it, with the control files Plan 9's queue uses (`sender`,
//! `recipients`, `data`, `attempts`, `next`, `error`).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::util::now_unix;

/// A queued message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueEntry {
    /// The queue id (a directory name).
    pub id: String,
    /// The envelope sender.
    pub sender: String,
    /// The envelope recipients.
    pub recipients: Vec<String>,
    /// The RFC 5322 message.
    pub data: Vec<u8>,
    /// Failed attempts so far.
    pub attempts: u32,
    /// When it entered the queue.
    pub created: i64,
    /// When the next attempt is due.
    pub next_attempt: i64,
    /// The last failure's words.
    pub last_error: String,
}

/// A retry schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// The first delay, in seconds.
    pub initial: i64,
    /// The multiplier after each failure.
    pub factor: u32,
    /// The cap on a delay.
    pub max_delay: i64,
    /// How many failures before the message is returned.
    pub max_attempts: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self { initial: 60, factor: 4, max_delay: 6 * 60 * 60, max_attempts: 5 }
    }
}

impl RetryPolicy {
    /// The delay after `attempts` failures (one or more).
    pub fn delay(&self, attempts: u32) -> i64 {
        let mut delay = self.initial.max(1);
        for _ in 1..attempts.max(1) {
            delay = delay.saturating_mul(i64::from(self.factor.max(1)));
            if delay >= self.max_delay {
                return self.max_delay;
            }
        }
        delay.min(self.max_delay)
    }
}

/// Where a queued message is handed off.
pub trait QueueTransport {
    /// Try to deliver one entry.
    fn deliver(&mut self, entry: &QueueEntry) -> Result<(), String>;
}

/// What a `runq` pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunReport {
    /// Entries delivered and removed.
    pub sent: usize,
    /// Entries left for a later attempt.
    pub deferred: usize,
    /// Entries returned after the last attempt.
    pub failed: usize,
    /// Entries that were not due.
    pub waiting: usize,
}

/// A spool directory.
#[derive(Clone, Debug)]
pub struct Queue {
    root: PathBuf,
}

impl Queue {
    /// A queue rooted at a directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Queue a message and answer its id.
    pub fn enqueue(&self, sender: &str, recipients: &[String], data: &[u8]) -> io::Result<String> {
        self.enqueue_at(sender, recipients, data, now_unix())
    }

    /// Queue a message with an explicit creation time.
    pub fn enqueue_at(
        &self,
        sender: &str,
        recipients: &[String],
        data: &[u8],
        created: i64,
    ) -> io::Result<String> {
        if recipients.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "no recipients"));
        }
        fs::create_dir_all(&self.root)?;
        let id = format!("{}.{:x}.{}", created, next_sequence(), std::process::id());
        let temp = self.root.join(format!(".tmp-{id}"));
        let final_dir = self.root.join(&id);
        fs::create_dir_all(&temp)?;
        let write = || -> io::Result<()> {
            write_file(&temp.join("sender"), sender.as_bytes())?;
            write_file(&temp.join("recipients"), recipients.join("\n").as_bytes())?;
            write_file(&temp.join("data"), data)?;
            write_file(&temp.join("attempts"), b"0")?;
            write_file(&temp.join("next"), created.to_string().as_bytes())?;
            write_file(&temp.join("error"), b"")?;
            Ok(())
        };
        if let Err(error) = write() {
            let _ = fs::remove_dir_all(&temp);
            return Err(error);
        }
        fs::rename(&temp, &final_dir)?;
        Ok(id)
    }

    /// Read every entry, oldest first.
    pub fn entries(&self) -> io::Result<Vec<QueueEntry>> {
        let read = match fs::read_dir(&self.root) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut entries = Vec::new();
        for entry in read {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if let Ok(queued) = self.read_entry(&name) {
                entries.push(queued);
            }
        }
        entries.sort_by_key(|entry| (entry.created, entry.id.clone()));
        Ok(entries)
    }

    /// Read one entry by id.
    pub fn entry(&self, id: &str) -> io::Result<QueueEntry> {
        self.read_entry(id)
    }

    fn entry_dir(&self, id: &str) -> io::Result<PathBuf> {
        if id.is_empty()
            || id.starts_with('.')
            || id == ".."
            || id.contains(['/', '\\', '\0'])
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad queue id"));
        }
        Ok(self.root.join(id))
    }

    fn read_entry(&self, id: &str) -> io::Result<QueueEntry> {
        let dir = self.entry_dir(id)?;
        let sender = String::from_utf8_lossy(&fs::read(dir.join("sender"))?).into_owned();
        let recipients = lossy_lines(&fs::read(dir.join("recipients"))?);
        let data = fs::read(dir.join("data"))?;
        let attempts = read_number(&dir.join("attempts"))? as u32;
        let next_attempt = read_number(&dir.join("next"))?;
        let created = id.split('.').next().and_then(|value| value.parse().ok()).unwrap_or(0);
        let last_error = String::from_utf8_lossy(&fs::read(dir.join("error")).unwrap_or_default())
            .trim()
            .to_owned();
        Ok(QueueEntry {
            id: id.to_owned(),
            sender,
            recipients,
            data,
            attempts,
            created,
            next_attempt,
            last_error,
        })
    }

    /// Remove an entry.
    pub fn remove(&self, id: &str) -> io::Result<()> {
        let dir = self.entry_dir(id)?;
        fs::remove_dir_all(&dir)
    }

    /// Record a failure and schedule the next attempt.
    pub fn defer(
        &self,
        entry: &QueueEntry,
        attempts: u32,
        next_attempt: i64,
        error: &str,
    ) -> io::Result<()> {
        let dir = self.entry_dir(&entry.id)?;
        write_atomic(&dir.join("attempts"), attempts.to_string().as_bytes())?;
        write_atomic(&dir.join("next"), next_attempt.to_string().as_bytes())?;
        write_atomic(&dir.join("error"), error.as_bytes())?;
        Ok(())
    }

    /// Run every due entry once.
    pub fn run_due(
        &self,
        now: i64,
        transport: &mut dyn QueueTransport,
        policy: &RetryPolicy,
    ) -> io::Result<RunReport> {
        let mut report = RunReport::default();
        for entry in self.entries()? {
            if entry.next_attempt > now {
                report.waiting += 1;
                continue;
            }
            match transport.deliver(&entry) {
                Ok(()) => {
                    self.remove(&entry.id)?;
                    report.sent += 1;
                }
                Err(error) => {
                    let attempts = entry.attempts.saturating_add(1);
                    if attempts >= policy.max_attempts {
                        self.remove(&entry.id)?;
                        report.failed += 1;
                    } else {
                        let next = now.saturating_add(policy.delay(attempts));
                        self.defer(&entry, attempts, next, &error)?;
                        report.deferred += 1;
                    }
                }
            }
        }
        Ok(report)
    }
}

fn lossy_lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn write_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    write_file(&temp, contents)?;
    fs::rename(temp, path)
}

fn read_number(path: &Path) -> io::Result<i64> {
    let text = String::from_utf8_lossy(&fs::read(path)?).trim().to_owned();
    text.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad queue number"))
}

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn next_sequence() -> u64 {
    SEQUENCE.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDir;

    struct Flaky {
        calls: usize,
        fail_for: usize,
    }

    impl QueueTransport for Flaky {
        fn deliver(&mut self, _entry: &QueueEntry) -> Result<(), String> {
            self.calls += 1;
            if self.calls <= self.fail_for {
                Err(String::from("temporary failure"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn entries_round_trip_through_the_spool() {
        let dir = TempDir::new("queue").unwrap();
        let queue = Queue::new(dir.path());
        let id = queue
            .enqueue_at(
                "alice@example.com",
                &[String::from("bob@example.com")],
                b"Subject: queued\r\n\r\nbody\r\n",
                100,
            )
            .unwrap();
        assert!(!id.starts_with('.'));
        let entries = queue.entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].sender, "alice@example.com");
        assert_eq!(entries[0].recipients, vec![String::from("bob@example.com")]);
        assert_eq!(entries[0].attempts, 0);
        assert_eq!(entries[0].next_attempt, 100);
        queue.defer(&entries[0], 1, 200, "try later").unwrap();
        let entry = queue.entry(&id).unwrap();
        assert_eq!(entry.attempts, 1);
        assert_eq!(entry.next_attempt, 200);
        assert_eq!(entry.last_error, "try later");
        queue.remove(&id).unwrap();
        assert!(queue.entries().unwrap().is_empty());
    }

    #[test]
    fn runq_retries_with_backoff_then_gives_up() {
        let dir = TempDir::new("runq").unwrap();
        let queue = Queue::new(dir.path());
        queue.enqueue_at("a@b", &[String::from("c@d")], b"one", 0).unwrap();
        let policy = RetryPolicy { initial: 10, factor: 2, max_delay: 30, max_attempts: 3 };
        let mut transport = Flaky { calls: 0, fail_for: 100 };
        let first = queue.run_due(0, &mut transport, &policy).unwrap();
        assert_eq!(first, RunReport { sent: 0, deferred: 1, failed: 0, waiting: 0 });
        let entry = queue.entries().unwrap().remove(0);
        assert_eq!(entry.attempts, 1);
        assert_eq!(entry.next_attempt, 10);
        // Not due yet.
        let none = queue.run_due(5, &mut transport, &policy).unwrap();
        assert_eq!(none.waiting, 1);
        let second = queue.run_due(10, &mut transport, &policy).unwrap();
        assert_eq!(second.deferred, 1);
        let entry = queue.entries().unwrap().remove(0);
        assert_eq!(entry.attempts, 2);
        assert_eq!(entry.next_attempt, 30);
        let third = queue.run_due(30, &mut transport, &policy).unwrap();
        assert_eq!(third.failed, 1);
        assert!(queue.entries().unwrap().is_empty());
    }

    #[test]
    fn a_transient_failure_then_success_removes_the_entry() {
        let dir = TempDir::new("runq-ok").unwrap();
        let queue = Queue::new(dir.path());
        queue.enqueue_at("a@b", &[String::from("c@d")], b"one", 0).unwrap();
        let policy = RetryPolicy { initial: 5, factor: 2, max_delay: 60, max_attempts: 5 };
        let mut transport = Flaky { calls: 0, fail_for: 1 };
        queue.run_due(0, &mut transport, &policy).unwrap();
        let report = queue.run_due(5, &mut transport, &policy).unwrap();
        assert_eq!(report.sent, 1);
        assert!(queue.entries().unwrap().is_empty());
    }

    #[test]
    fn retry_policy_saturates() {
        let policy = RetryPolicy { initial: 60, factor: 4, max_delay: 3600, max_attempts: 9 };
        assert_eq!(policy.delay(1), 60);
        assert_eq!(policy.delay(2), 240);
        assert_eq!(policy.delay(3), 960);
        assert_eq!(policy.delay(9), 3600);
    }

    #[test]
    fn queue_refuses_path_traversal_ids() {
        let dir = TempDir::new("queue-trav").unwrap();
        let sentinel = dir.join("keep");
        fs::create_dir_all(&sentinel).unwrap();
        let spool = dir.join("spool");
        fs::create_dir_all(&spool).unwrap();
        let queue = Queue::new(&spool);
        assert!(queue.entry("../keep").is_err());
        assert!(queue.remove("../keep").is_err());
        assert!(sentinel.exists(), "path traversal remove must not delete sibling dirs");
    }
}
