//! Coalescing window between a burst of qid changes and the application.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::event::{Event, EventKind, sort_events};

/// How long a burst is allowed to settle, and its absolute cap.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DebounceConfig {
    pub quiet: Duration,
    pub max_wait: Duration,
}

impl Default for DebounceConfig {
    fn default() -> Self {
        Self { quiet: Duration::from_millis(100), max_wait: Duration::from_secs(1) }
    }
}

impl DebounceConfig {
    pub const fn new(quiet: Duration, max_wait: Duration) -> Self {
        Self { quiet, max_wait }
    }

    /// Zero-length windows release immediately; the host tests use this
    /// for deterministic polling.
    pub const fn immediate() -> Self {
        Self { quiet: Duration::ZERO, max_wait: Duration::ZERO }
    }
}

/// Accumulates events, merging repeated changes to the same name.
#[derive(Clone, Debug)]
pub struct Debouncer {
    config: DebounceConfig,
    pending: BTreeMap<(EventKind, PathBuf), Event>,
    first_seen: Option<Instant>,
    last_seen: Option<Instant>,
}

impl Debouncer {
    pub fn new(config: DebounceConfig) -> Self {
        Self { config, pending: BTreeMap::new(), first_seen: None, last_seen: None }
    }

    pub fn config(&self) -> DebounceConfig {
        self.config
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Offer one event.  Returns whatever is ready at `now`.
    pub fn push(&mut self, event: Event, now: Instant) -> Vec<Event> {
        if self.config.quiet.is_zero() {
            return vec![event];
        }
        self.first_seen.get_or_insert(now);
        self.last_seen = Some(now);
        self.merge(event);
        let capped = self
            .first_seen
            .and_then(|first| now.checked_duration_since(first))
            .is_some_and(|elapsed| elapsed >= self.config.max_wait);
        if capped {
            return self.flush();
        }
        self.tick(now)
    }

    /// Release a burst whose quiet period has elapsed.
    pub fn tick(&mut self, now: Instant) -> Vec<Event> {
        let quiet_elapsed = self
            .last_seen
            .and_then(|last| now.checked_duration_since(last))
            .is_some_and(|elapsed| elapsed >= self.config.quiet);
        if quiet_elapsed { self.flush() } else { Vec::new() }
    }

    /// Release everything immediately (also used on drop/shutdown).
    pub fn flush(&mut self) -> Vec<Event> {
        self.first_seen = None;
        self.last_seen = None;
        let mut events: Vec<Event> = std::mem::take(&mut self.pending).into_values().collect();
        sort_events(&mut events);
        events
    }

    fn merge(&mut self, event: Event) {
        let Some(path) = event.path().cloned() else {
            return;
        };

        // A create followed by a remove inside one window never existed as
        // far as the application is concerned.
        if event.kind == EventKind::Remove
            && self.pending.remove(&(EventKind::Create, path.clone())).is_some()
        {
            return;
        }

        // Create then modify is still a create.
        if event.kind == EventKind::Modify
            && self.pending.contains_key(&(EventKind::Create, path.clone()))
        {
            return;
        }

        let key = (event.kind, path);
        self.pending.insert(key, event);
    }
}
