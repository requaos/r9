//! Plan 9 native filesystem notification.
//!
//! There is no inotify or kqueue on r9: a server reports change with
//! `stat(5)`'s `Qid.vers`, and a lease-aware server may also send
//! `Tlease_revoke`.  This crate polls the former through [`StatProvider`]
//! and translates the latter through [`LeaseAdapter`], producing debounced
//! [`Event`]s for a UI or editor reload path.

#![forbid(unsafe_code)]

mod debounce;
mod diff;
mod event;
mod lease;
mod provider;
mod qid;
mod watcher;

pub use debounce::{DebounceConfig, Debouncer};
pub use diff::diff_snapshots;
pub use event::{Error, ErrorKind, Event, EventKind, Result};
pub use lease::{LeaseAdapter, LeaseRevoke};
pub use provider::{DirEntry, FsStatProvider, Stat, StatProvider};
pub use qid::{QTAPPEND, QTAUTH, QTDIR, QTEXCL, QTFILE, QTLEASED, QTMOUNT, QTTMP, Qid};
pub use watcher::{
    Config, PollWatcher, RecommendedWatcher, RecursiveMode, Snapshot, Watcher, recommended_watcher,
};

/// The crate's name, for diagnostics.
pub const CRATE_NAME: &str = "notify-r9";
