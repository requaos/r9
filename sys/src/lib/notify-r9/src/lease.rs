//! `Tlease_revoke` to change-event adapter.
//!
//! A lease-aware 9P2000.aead server sends `Tlease_revoke` with the qid it
//! is about to change.  The adapter remembers the last version seen for a
//! qid and turns a newer revoke into one `Modify`; a duplicate or stale
//! revoke stays silent.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::event::{Error, ErrorKind, Event, EventKind, Result};
use crate::provider::Stat;
use crate::qid::Qid;
use crate::watcher::Snapshot;

/// A server callback: `Tlease_revoke`'s qid, optionally accompanied by
/// the path the client resolved it to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LeaseRevoke {
    pub qid: Qid,
    pub path: Option<PathBuf>,
}

impl LeaseRevoke {
    pub const fn new(qid: Qid) -> Self {
        Self { qid, path: None }
    }

    pub fn with_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }
}

/// Tracks `Qid.path -> (path, vers)` and filters stale revokes.
#[derive(Clone, Debug, Default)]
pub struct LeaseAdapter {
    known: BTreeMap<u64, (PathBuf, u32)>,
}

impl LeaseAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, path: impl Into<PathBuf>, stat: &Stat) {
        self.known.insert(stat.qid.path, (path.into(), stat.qid.vers));
    }

    pub fn observe_snapshot(&mut self, snapshot: &Snapshot) {
        for (path, stat) in snapshot.entries() {
            self.observe(path.clone(), stat);
        }
    }

    pub fn version_of(&self, path: u64) -> Option<u32> {
        self.known.get(&path).map(|(_, vers)| *vers)
    }

    /// Translate one revoke, updating the remembered version.
    pub fn revoke(&mut self, revoke: &LeaseRevoke) -> Result<Option<Event>> {
        if revoke.qid.path == 0 {
            return Err(Error::new(ErrorKind::UnknownQid, "lease revoke with qid.path 0"));
        }

        let entry = self.known.get(&revoke.qid.path).cloned();
        let (path, known_vers) = match (entry, revoke.path.clone()) {
            (Some((path, vers)), _) => (path, vers),
            (None, Some(path)) => (path, revoke.qid.vers.saturating_sub(1)),
            (None, None) => {
                return Err(Error::new(
                    ErrorKind::UnknownQid,
                    format!("lease revoke for qid {}", revoke.qid.path),
                ));
            }
        };

        if revoke.qid.vers <= known_vers {
            return Ok(None);
        }

        self.known.insert(revoke.qid.path, (path.clone(), revoke.qid.vers));
        Ok(Some(Event::new(EventKind::Modify, path)))
    }
}
