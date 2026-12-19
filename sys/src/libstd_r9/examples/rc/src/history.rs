//! Persistent shell history: `$home/lib/rc_history` (or `history.path`),
//! bounded by `history.maxEntries`, with MRU deduplication, optional
//! ignore-leading-space, prefix-filtered Up/Down navigation, Ctrl-R
//! substring search and top-suggestion lookup for ghost text.
//!
//! Storage sits behind [`HistoryStore`] so host tests use an in-memory
//! mock; [`FileHistoryStore`] is the `std::fs` implementation for r9 and
//! host runs.

use std::io;
use std::path::PathBuf;

use crate::config::RcConfig;

/// Persistent history storage.
pub trait HistoryStore {
    /// Read the raw history log; a missing log is empty.
    fn read(&self) -> io::Result<Vec<u8>>;
    /// Replace the history log with `bytes`.
    fn write(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// In-memory [`HistoryStore`] for host tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryHistoryStore {
    /// The stored bytes.
    pub bytes: Vec<u8>,
    /// How many writes have happened.
    pub writes: usize,
}

impl HistoryStore for MemoryHistoryStore {
    fn read(&self) -> io::Result<Vec<u8>> {
        Ok(self.bytes.clone())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes.clear();
        self.bytes.extend_from_slice(bytes);
        self.writes += 1;
        Ok(())
    }
}

/// A history log at a filesystem path.
#[derive(Clone, Debug)]
pub struct FileHistoryStore {
    path: PathBuf,
}

impl FileHistoryStore {
    /// A store at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The path.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl HistoryStore for FileHistoryStore {
    fn read(&self) -> io::Result<Vec<u8>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&self.path, bytes)
    }
}

/// In-memory shell history, oldest entry first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    entries: Vec<Vec<u8>>,
    max_entries: usize,
    ignore_duplicates: bool,
    ignore_space: bool,
}

impl Default for History {
    fn default() -> Self {
        Self::from_limits(10_000, true, true)
    }
}

impl History {
    /// A history honoring `config`'s `history.*` fields.
    pub fn from_config(config: &RcConfig) -> Self {
        Self::from_limits(
            config.history_max_entries,
            config.history_ignore_duplicates,
            config.history_ignore_space,
        )
    }

    /// A history with explicit limits.
    pub fn from_limits(
        max_entries: usize,
        ignore_duplicates: bool,
        ignore_space: bool,
    ) -> Self {
        Self { entries: Vec::new(), max_entries, ignore_duplicates, ignore_space }
    }

    /// Load a history log from `store`.  Missing logs and blank lines are
    /// ignored; the retained suffix is capped at `maxEntries`.
    pub fn load(store: &dyn HistoryStore, config: &RcConfig) -> io::Result<Self> {
        let mut history = Self::from_config(config);
        history.load_bytes(&store.read()?);
        Ok(history)
    }

    /// Replace entries from raw log bytes.
    pub fn load_bytes(&mut self, bytes: &[u8]) {
        self.entries.clear();
        for line in bytes.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            self.entries.push(line.to_vec());
        }
        self.enforce_cap();
    }

    /// The entries, oldest first.
    pub fn entries(&self) -> &[Vec<u8>] {
        &self.entries
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the history is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Record `line`, returning whether the history changed.
    pub fn add(&mut self, line: &[u8]) -> bool {
        if line.is_empty() {
            return false;
        }
        if self.ignore_space && line.first().is_some_and(u8::is_ascii_whitespace) {
            return false;
        }
        if self.ignore_duplicates
            && let Some(index) = self.entries.iter().position(|entry| entry == line)
        {
            if index + 1 == self.entries.len() {
                return false;
            }
            self.entries.remove(index);
        }
        self.entries.push(line.to_vec());
        self.enforce_cap();
        true
    }

    fn enforce_cap(&mut self) {
        if self.entries.len() > self.max_entries {
            let excess = self.entries.len() - self.max_entries;
            self.entries.drain(..excess);
        }
    }

    /// Serialize the log: one entry per line, trailing newline when
    /// non-empty.
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in &self.entries {
            out.extend_from_slice(entry);
            out.push(b'\n');
        }
        out
    }

    /// Write the bounded history to `store`.
    pub fn persist(&self, store: &mut dyn HistoryStore) -> io::Result<()> {
        store.write(&self.serialize())
    }

    /// Add one line and persist it, returning whether the history changed.
    pub fn record(
        &mut self,
        store: &mut dyn HistoryStore,
        line: &[u8],
    ) -> io::Result<bool> {
        let changed = self.add(line);
        if changed {
            self.persist(store)?;
        }
        Ok(changed)
    }

    /// Entries beginning with `prefix`, newest first.
    pub fn prefix_matches(&self, prefix: &[u8]) -> Vec<Vec<u8>> {
        self.entries
            .iter()
            .rev()
            .filter(|entry| entry.starts_with(prefix))
            .cloned()
            .collect()
    }

    /// Entries containing `needle`, newest first.  An empty needle matches
    /// every entry.
    pub fn substring_matches(&self, needle: &[u8]) -> Vec<Vec<u8>> {
        self.entries
            .iter()
            .rev()
            .filter(|entry| contains_bytes(entry, needle))
            .cloned()
            .collect()
    }

    /// The newest entry beginning with `prefix`.
    pub fn top_suggestion(&self, prefix: &[u8]) -> Option<Vec<u8>> {
        self.entries.iter().rev().find(|entry| entry.starts_with(prefix)).cloned()
    }

    /// The suffix after `prefix` of the newest matching entry, when longer.
    pub fn suggestion_suffix(&self, prefix: &[u8]) -> Option<Vec<u8>> {
        let entry = self.top_suggestion(prefix)?;
        if entry.len() > prefix.len() {
            Some(entry[prefix.len()..].to_vec())
        } else {
            None
        }
    }

    /// The newest entry containing `needle` (Ctrl-R search).
    pub fn search_substring(&self, needle: &[u8]) -> Option<Vec<u8>> {
        self.entries.iter().rev().find(|entry| contains_bytes(entry, needle)).cloned()
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// Prefix-filtered Up/Down navigation state, preserving the draft line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefixNav {
    matches: Vec<Vec<u8>>,
    index: Option<usize>,
    draft: Vec<u8>,
}

impl PrefixNav {
    /// Start navigating the prefix matches of `history`, saving `draft`.
    pub fn new(history: &History, prefix: &[u8], draft: &[u8]) -> Self {
        Self {
            matches: history.prefix_matches(prefix),
            index: None,
            draft: draft.to_vec(),
        }
    }

    /// Move to an older match or return `None` at the oldest.
    pub fn up(&mut self) -> Option<Vec<u8>> {
        if self.matches.is_empty() {
            return None;
        }
        let next = match self.index {
            None => 0,
            Some(index) if index + 1 < self.matches.len() => index + 1,
            Some(index) => index,
        };
        self.index = Some(next);
        Some(self.matches[next].clone())
    }

    /// Move to a newer match, returning the saved draft after the newest.
    pub fn down(&mut self) -> Option<Vec<u8>> {
        match self.index {
            None => None,
            Some(0) => {
                self.index = None;
                Some(self.draft.clone())
            }
            Some(index) => {
                self.index = Some(index - 1);
                Some(self.matches[index - 1].clone())
            }
        }
    }

    /// Current position: `None` means the draft.
    pub fn index(&self) -> Option<usize> {
        self.index
    }

    /// The matches, newest first.
    pub fn matches(&self) -> &[Vec<u8>] {
        &self.matches
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use super::*;

    fn assert_entries(history: &History, want: &[&[u8]]) {
        let got: Vec<&[u8]> = history.entries().iter().map(Vec::as_slice).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn load_missing_log_is_empty_and_round_trips_through_persist() {
        let mut store = MemoryHistoryStore::default();
        let config = RcConfig::default();
        let mut history = History::load(&store, &config).expect("load");
        assert!(history.is_empty());
        assert!(history.add(b"ls -l"));
        assert!(history.add(b"echo hi"));
        history.persist(&mut store).expect("persist");
        assert_eq!(store.bytes, b"ls -l\necho hi\n");
        assert_eq!(store.writes, 1);
        let loaded = History::load(&store, &config).expect("reload");
        assert_eq!(loaded.entries(), history.entries());
    }

    #[test]
    fn max_entries_caps_oldest_entries() {
        let mut history = History::from_limits(3, true, true);
        for line in [b"a".as_slice(), b"b", b"c", b"d", b"e"] {
            history.add(line);
        }
        assert_eq!(history.entries(), &[b"c".to_vec(), b"d".to_vec(), b"e".to_vec()]);
        let mut loaded = History::from_limits(2, true, true);
        loaded.load_bytes(b"a\nb\nc\n");
        assert_eq!(loaded.entries(), &[b"b".to_vec(), b"c".to_vec()]);
    }

    #[test]
    fn ignore_duplicates_deduplicates_in_mru_order() {
        let mut history = History::from_limits(10, true, true);
        assert!(history.add(b"a"));
        assert!(history.add(b"b"));
        assert!(history.add(b"a"));
        assert_eq!(history.entries(), &[b"b".to_vec(), b"a".to_vec()]);
        assert!(!history.add(b"a"), "already newest changes nothing");
        assert_eq!(history.entries(), &[b"b".to_vec(), b"a".to_vec()]);
        let mut keep = History::from_limits(10, false, true);
        keep.add(b"a");
        keep.add(b"a");
        assert_eq!(keep.entries(), &[b"a".to_vec(), b"a".to_vec()]);
    }

    #[test]
    fn ignore_space_and_empty_lines_are_skipped() {
        let mut history = History::from_limits(10, true, true);
        assert!(!history.add(b" ls"));
        assert!(!history.add(b""));
        assert!(history.add(b"ls"));
        assert_entries(&history, &[b"ls"]);
        let mut allow = History::from_limits(10, true, false);
        assert!(allow.add(b" ls"));
        assert_eq!(allow.entries(), &[b" ls".to_vec()]);
    }

    #[test]
    fn prefix_matches_are_newest_first_and_prefix_nav_preserves_draft() {
        let mut history = History::default();
        for line in [b"git status".as_slice(), b"ls", b"git log", b"git diff"] {
            history.add(line);
        }
        assert_eq!(
            history.prefix_matches(b"git "),
            vec![b"git diff".to_vec(), b"git log".to_vec(), b"git status".to_vec()]
        );
        let mut nav = PrefixNav::new(&history, b"git ", b"gi");
        assert_eq!(nav.up(), Some(b"git diff".to_vec()));
        assert_eq!(nav.up(), Some(b"git log".to_vec()));
        assert_eq!(nav.up(), Some(b"git status".to_vec()));
        assert_eq!(nav.up(), Some(b"git status".to_vec()), "stops at oldest");
        assert_eq!(nav.down(), Some(b"git log".to_vec()));
        assert_eq!(nav.down(), Some(b"git diff".to_vec()));
        assert_eq!(nav.down(), Some(b"gi".to_vec()), "returns to draft");
        assert_eq!(nav.down(), None);
        assert_eq!(nav.index(), None);
    }

    #[test]
    fn top_suggestion_and_suffix_prefer_newest() {
        let mut history = History::default();
        history.add(b"echo one");
        history.add(b"echo two");
        assert_eq!(history.top_suggestion(b"echo "), Some(b"echo two".to_vec()));
        assert_eq!(history.suggestion_suffix(b"echo t"), Some(b"wo".to_vec()));
        assert_eq!(history.suggestion_suffix(b"echo two"), None, "nothing left to add");
        assert_eq!(history.top_suggestion(b"zzz"), None);
        assert_eq!(history.top_suggestion(b""), Some(b"echo two".to_vec()));
    }

    #[test]
    fn substring_search_is_newest_first_and_handles_empty_needle() {
        let mut history = History::default();
        history.add(b"git status");
        history.add(b"echo status");
        history.add(b"ls");
        assert_eq!(history.search_substring(b"status"), Some(b"echo status".to_vec()));
        assert_eq!(
            history.substring_matches(b"status"),
            vec![b"echo status".to_vec(), b"git status".to_vec()]
        );
        assert_eq!(history.search_substring(b"nomatch"), None);
        assert_eq!(history.search_substring(b""), Some(b"ls".to_vec()));
        assert_eq!(history.substring_matches(b"").len(), 3);
    }

    #[test]
    fn record_only_writes_when_changed() {
        let mut store = MemoryHistoryStore::default();
        let mut history = History::default();
        assert!(history.record(&mut store, b"ls").expect("record"));
        assert_eq!(store.writes, 1);
        assert!(!history.record(&mut store, b"ls").expect("record"));
        assert_eq!(store.writes, 1, "unchanged duplicate does not rewrite");
        assert!(!history.record(&mut store, b" pwd").expect("ignore space"));
        assert_eq!(store.writes, 1);
    }

    #[test]
    fn file_store_reads_missing_as_empty_and_round_trips() {
        let dir = std::env::temp_dir().join(format!("r9-rc-history-{}", std::process::id()));
        let path = dir.join("sub").join("rc_history");
        let mut store = FileHistoryStore::new(&path);
        assert_eq!(store.read().expect("missing is empty"), Vec::<u8>::new());
        store.write(b"a\nb\n").expect("write");
        assert_eq!(store.read().expect("read"), b"a\nb\n");
        assert_eq!(store.path(), path.as_path());
        let _ = std::fs::remove_dir_all(dir);
    }
}
