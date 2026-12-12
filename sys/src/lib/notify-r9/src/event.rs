//! Watcher events and errors.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// What happened to a watched name.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum EventKind {
    /// A catch-all, kept for `notify` compatibility.
    Any,
    /// The name appeared.
    Create,
    /// `Qid.vers` moved or the length changed.
    Modify,
    /// The name disappeared.
    Remove,
    /// The name moved; the event's paths are `[from, to]`.
    Rename,
}

impl EventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Create => "create",
            Self::Modify => "modify",
            Self::Remove => "remove",
            Self::Rename => "rename",
        }
    }
}

/// A debounced change to one watched tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Event {
    pub kind: EventKind,
    pub paths: Vec<PathBuf>,
}

impl Event {
    pub fn new(kind: EventKind, path: impl Into<PathBuf>) -> Self {
        Self { kind, paths: vec![path.into()] }
    }

    pub fn rename(from: impl Into<PathBuf>, to: impl Into<PathBuf>) -> Self {
        Self { kind: EventKind::Rename, paths: vec![from.into(), to.into()] }
    }

    /// The primary path; a rename reports its source.
    pub fn path(&self) -> Option<&PathBuf> {
        self.paths.first()
    }

    /// For a rename, the destination.
    pub fn destination(&self) -> Option<&PathBuf> {
        (self.kind == EventKind::Rename).then(|| self.paths.get(1)).flatten()
    }

    fn sort_key(&self) -> (PathBuf, EventKind) {
        (self.paths.first().cloned().unwrap_or_default(), self.kind)
    }
}

/// The error classes the watcher reports.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ErrorKind {
    Io,
    NotWatched,
    Poisoned,
    UnknownQid,
}

/// A failed watch operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    pub fn io(err: io::Error) -> Self {
        Self::new(ErrorKind::Io, err.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind_name(), self.message)
    }
}

impl Error {
    fn kind_name(&self) -> &'static str {
        match self.kind {
            ErrorKind::Io => "io",
            ErrorKind::NotWatched => "not watched",
            ErrorKind::Poisoned => "poisoned",
            ErrorKind::UnknownQid => "unknown qid",
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::io(err)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn sort_events(events: &mut [Event]) {
    events.sort_by_key(|a| a.sort_key());
}
