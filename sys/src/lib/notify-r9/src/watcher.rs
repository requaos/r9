//! Polling watcher and the notify-compatible callback form.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::debounce::{DebounceConfig, Debouncer};
use crate::diff::diff_snapshots;
use crate::event::{Error, ErrorKind, Event, Result};
use crate::provider::{FsStatProvider, StatProvider};

pub use crate::diff::Snapshot;

/// Whether a watch descends into subdirectories.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RecursiveMode {
    Recursive,
    NonRecursive,
}

/// Poll cadence and debounce window.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub poll_interval: Duration,
    pub debounce: DebounceConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self { poll_interval: Duration::from_millis(500), debounce: DebounceConfig::default() }
    }
}

impl Config {
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval.max(Duration::from_millis(10));
        self
    }

    pub fn with_debounce(mut self, debounce: DebounceConfig) -> Self {
        self.debounce = debounce;
        self
    }
}

/// A deterministic, caller-driven qid watcher.
pub struct PollWatcher<P: StatProvider> {
    provider: P,
    roots: BTreeMap<PathBuf, RecursiveMode>,
    snapshot: Snapshot,
    debouncer: Debouncer,
}

impl<P: StatProvider> PollWatcher<P> {
    pub fn new(provider: P) -> Self {
        Self::with_debounce(provider, DebounceConfig::default())
    }

    pub fn with_debounce(provider: P, debounce: DebounceConfig) -> Self {
        Self {
            provider,
            roots: BTreeMap::new(),
            snapshot: Snapshot::new(),
            debouncer: Debouncer::new(debounce),
        }
    }

    pub fn provider(&self) -> &P {
        &self.provider
    }

    pub fn provider_mut(&mut self) -> &mut P {
        &mut self.provider
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Record a baseline for `path`, then emit events only for later change.
    pub fn watch(&mut self, path: &Path, mode: RecursiveMode) -> Result<()> {
        self.roots.insert(path.to_path_buf(), mode);
        self.rebaseline();
        Ok(())
    }

    pub fn unwatch(&mut self, path: &Path) -> Result<()> {
        if self.roots.remove(path).is_none() {
            return Err(Error::new(
                ErrorKind::NotWatched,
                format!("{} is not watched", path.display()),
            ));
        }
        self.snapshot
            .entries_mut()
            .retain(|candidate, _| !self.roots.keys().any(|root| candidate.starts_with(root)));
        self.rebaseline();
        Ok(())
    }

    /// Poll now and return every event whose debounce window has elapsed.
    pub fn poll(&mut self) -> Result<Vec<Event>> {
        self.poll_at(Instant::now())
    }

    pub fn poll_at(&mut self, now: Instant) -> Result<Vec<Event>> {
        let current = Snapshot::scan(&self.provider, self.roots.clone());
        let events = diff_snapshots(&self.snapshot, &current);
        self.snapshot = current;

        let mut ready = Vec::new();
        for event in events {
            ready.extend(self.debouncer.push(event, now));
        }
        ready.extend(self.debouncer.tick(now));
        Ok(ready)
    }

    /// Release any events still inside the quiet window.
    pub fn flush(&mut self) -> Vec<Event> {
        self.debouncer.flush()
    }

    fn rebaseline(&mut self) {
        self.snapshot = Snapshot::scan(&self.provider, self.roots.clone());
    }
}

/// A blocking callback watcher, the shape `notify` consumers expect.
pub struct RecommendedWatcher {
    inner: Arc<Mutex<PollWatcher<FsStatProvider>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RecommendedWatcher {
    pub fn new<F>(mut handler: F, config: Config) -> Result<Self>
    where
        F: FnMut(Result<Event>) + Send + 'static,
    {
        let inner = Arc::new(Mutex::new(PollWatcher::with_debounce(
            FsStatProvider::new(),
            config.debounce,
        )));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Arc::clone(&inner);
        let worker_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name(String::from("notify-r9"))
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    thread::park_timeout(config.poll_interval);
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let ready = match worker.lock() {
                        Ok(mut watcher) => watcher.poll(),
                        Err(_) => {
                            handler(Err(Error::new(ErrorKind::Poisoned, "watcher lock")));
                            return;
                        }
                    };
                    match ready {
                        Ok(events) => {
                            for event in events {
                                handler(Ok(event));
                            }
                        }
                        Err(err) => handler(Err(err)),
                    }
                }
            })
            .map_err(Error::io)?;

        Ok(Self { inner, stop, thread: Some(thread) })
    }

    pub fn watch(&mut self, path: &Path, mode: RecursiveMode) -> Result<()> {
        self.inner
            .lock()
            .map_err(|_| Error::new(ErrorKind::Poisoned, "watcher lock"))?
            .watch(path, mode)
    }

    pub fn unwatch(&mut self, path: &Path) -> Result<()> {
        self.inner
            .lock()
            .map_err(|_| Error::new(ErrorKind::Poisoned, "watcher lock"))?
            .unwatch(path)
    }
}

impl Drop for RecommendedWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// The operations common to the callback watcher.
pub trait Watcher {
    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> Result<()>;
    fn unwatch(&mut self, path: &Path) -> Result<()>;
}

impl<P: StatProvider> Watcher for PollWatcher<P> {
    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> Result<()> {
        PollWatcher::watch(self, path, mode)
    }

    fn unwatch(&mut self, path: &Path) -> Result<()> {
        PollWatcher::unwatch(self, path)
    }
}

impl Watcher for RecommendedWatcher {
    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> Result<()> {
        RecommendedWatcher::watch(self, path, mode)
    }

    fn unwatch(&mut self, path: &Path) -> Result<()> {
        RecommendedWatcher::unwatch(self, path)
    }
}

pub fn recommended_watcher<F>(handler: F) -> Result<RecommendedWatcher>
where
    F: FnMut(Result<Event>) + Send + 'static,
{
    RecommendedWatcher::new(handler, Config::default())
}
