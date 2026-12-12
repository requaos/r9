//! Tree snapshots and the `Qid.vers` diff.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::event::{Event, EventKind, sort_events};
use crate::provider::StatProvider;
use crate::watcher::RecursiveMode;

/// One point-in-time view of every watched name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Snapshot {
    entries: BTreeMap<PathBuf, crate::provider::Stat>,
}

impl Snapshot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Walk each root, ignoring names that vanish mid-walk.
    pub fn scan<P: StatProvider + ?Sized>(
        provider: &P,
        roots: impl IntoIterator<Item = (PathBuf, RecursiveMode)>,
    ) -> Self {
        let mut snapshot = Self::new();
        for (root, mode) in roots {
            snapshot.walk(provider, &root, mode == RecursiveMode::Recursive);
        }
        snapshot
    }

    fn walk<P: StatProvider + ?Sized>(&mut self, provider: &P, path: &Path, recursive: bool) {
        let Ok(stat) = provider.stat(path) else {
            return;
        };
        let is_dir = stat.is_dir();
        self.entries.insert(path.to_path_buf(), stat);
        if !is_dir {
            return;
        }
        let Ok(children) = provider.read_dir(path) else {
            return;
        };
        for child in children {
            let child_is_dir = child.stat.is_dir();
            self.entries.insert(child.path.clone(), child.stat);
            if recursive && child_is_dir {
                self.walk(provider, &child.path, true);
            }
        }
    }

    pub fn get(&self, path: &Path) -> Option<&crate::provider::Stat> {
        self.entries.get(path)
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.entries.keys()
    }

    pub(crate) fn entries(&self) -> &BTreeMap<PathBuf, crate::provider::Stat> {
        &self.entries
    }

    pub(crate) fn entries_mut(&mut self) -> &mut BTreeMap<PathBuf, crate::provider::Stat> {
        &mut self.entries
    }
}

/// Compare two snapshots into create/modify/remove/rename events.
///
/// Directory `Qid.vers` moves on every child change; those moves are
/// deliberately silent so one file write cannot produce a storm of parent
/// "modify" events.  File renames are matched by `Qid.path`, which is the
/// only stable identity across a move.
pub fn diff_snapshots(previous: &Snapshot, current: &Snapshot) -> Vec<Event> {
    let mut events = Vec::new();
    let mut created: BTreeSet<PathBuf> = BTreeSet::new();
    let mut removed: BTreeSet<PathBuf> = BTreeSet::new();

    for (path, stat) in current.entries() {
        match previous.entries().get(path) {
            None => {
                created.insert(path.clone());
            }
            Some(old) => {
                if old.qid.is_dir() || stat.qid.is_dir() {
                    continue;
                }
                if old.qid.path != stat.qid.path
                    || old.qid.vers != stat.qid.vers
                    || old.length != stat.length
                {
                    events.push(Event::new(EventKind::Modify, path.clone()));
                }
            }
        }
    }

    for path in previous.entries().keys() {
        if !current.entries().contains_key(path) {
            removed.insert(path.clone());
        }
    }

    // Match a removed file to a created file with the same non-zero qid.
    let mut removed_by_qid: BTreeMap<u64, PathBuf> = BTreeMap::new();
    for path in &removed {
        if let Some(stat) = previous.entries().get(path)
            && !stat.qid.is_dir()
            && stat.qid.path != 0
        {
            removed_by_qid.insert(stat.qid.path, path.clone());
        }
    }

    let mut renamed_from: BTreeSet<PathBuf> = BTreeSet::new();
    for path in &created {
        let Some(stat) = current.entries().get(path) else {
            continue;
        };
        if stat.qid.is_dir() || stat.qid.path == 0 {
            continue;
        }
        if let Some(from) = removed_by_qid.get(&stat.qid.path)
            && !renamed_from.contains(from)
        {
            events.push(Event::rename(from.clone(), path.clone()));
            renamed_from.insert(from.clone());
            removed.remove(from);
        }
    }

    for path in created {
        if !events
            .iter()
            .any(|event| event.kind == EventKind::Rename && event.destination() == Some(&path))
        {
            events.push(Event::new(EventKind::Create, path));
        }
    }

    for path in removed {
        events.push(Event::new(EventKind::Remove, path));
    }

    sort_events(&mut events);
    events
}
