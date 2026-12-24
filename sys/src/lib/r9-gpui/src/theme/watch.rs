//! Live theme watcher for explicit preview configs and the active
//! `R9_RIO_CONFIG` / `/cfg/r9/current` source.
//!
//! Polling is allocation-free once the file is unchanged: reads reuse an
//! internal buffer and compare the bounded contents against the last seen
//! bytes.  Invalid or partially written configs are ignored, the last good
//! [`Theme`] is retained, and a deduplicated diagnostic is available.

use std::fs::File;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use r9_desktop_config::{CONFIG_ENV, DEFAULT_ROOT, MAX_FILE_BYTES, decode, resolve};

use super::Theme;

/// Default cadence for apps that drive [`ThemeWatcher::poll`] off their loop.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(150);

const MAX_POINTER_BYTES: usize = 64;
const MAX_DIAGNOSTICS: usize = 32;

#[derive(Clone, Debug)]
enum WatchSource {
    Explicit(String),
    Active { env_path: Option<String>, root: String },
}

enum ReadError {
    Io(std::io::Error),
    TooLarge,
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(err) => write!(f, "{err}"),
            ReadError::TooLarge => write!(f, "exceeds {MAX_FILE_BYTES} bytes"),
        }
    }
}

impl From<std::io::Error> for ReadError {
    fn from(err: std::io::Error) -> Self {
        ReadError::Io(err)
    }
}

/// Watches an explicit config path or the active generation pointer.
pub struct ThemeWatcher {
    source: WatchSource,
    last_seen: Option<(String, Vec<u8>)>,
    target: String,
    scratch: Vec<u8>,
    pointer_path: String,
    pointer_scratch: Vec<u8>,
    theme: Theme,
    diagnostics: Vec<String>,
}

impl ThemeWatcher {
    /// Watch `R9_RIO_CONFIG` when set, otherwise `/cfg/r9/current` and its
    /// target generation's `svc/desktop.cfg`.
    pub fn active() -> Self {
        let env_path = std::env::var(CONFIG_ENV).ok().filter(|path| !path.is_empty());
        Self::new(WatchSource::Active { env_path, root: DEFAULT_ROOT.to_string() })
    }

    /// Active-pointer watcher rooted at `root` instead of `/cfg/r9` (host tests
    /// and explicit installations).
    pub fn active_at_root(root: impl Into<String>) -> Self {
        Self::new(WatchSource::Active { env_path: None, root: root.into() })
    }

    /// Watch a specific file (installer preview or pinned config).
    pub fn for_path(path: impl Into<String>) -> Self {
        Self::new(WatchSource::Explicit(path.into()))
    }

    fn new(source: WatchSource) -> Self {
        Self {
            source,
            last_seen: None,
            target: String::new(),
            scratch: Vec::new(),
            pointer_path: String::new(),
            pointer_scratch: Vec::new(),
            theme: Theme::classic(),
            diagnostics: Vec::new(),
        }
    }

    /// The last good theme (classic until the first valid read).
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Recent deduplicated diagnostics (oldest first, capped).
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn last_diagnostic(&self) -> Option<&str> {
        self.diagnostics.last().map(String::as_str)
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Read the watched source; returns `Some` only when a valid config
    /// changed since the last poll.  Missing, oversized, or invalid configs
    /// return `None` and keep [`Self::theme`] at the last good value.
    pub fn poll(&mut self) -> Option<Theme> {
        match self.resolve_target() {
            Ok(true) => {}
            Ok(false) => return None,
            Err(message) => {
                self.note(message);
                return None;
            }
        }
        if let Err(err) = read_bounded(&self.target, MAX_FILE_BYTES, &mut self.scratch) {
            let message = format!("{}: {err}", self.target);
            self.note(message);
            return None;
        }
        if let Some((last_path, last_bytes)) = &self.last_seen
            && last_path == &self.target
            && last_bytes.as_slice() == self.scratch.as_slice()
        {
            return None;
        }
        let theme = match decode(&self.scratch) {
            Ok(file) => Theme::from_resolved(&resolve(&file.settings)),
            Err(err) => {
                // Remember the invalid bytes so an unchanged broken file is
                // not decoded on every tick.
                let message = format!("{}: {err}; keeping last good theme", self.target);
                self.last_seen = Some((self.target.clone(), self.scratch.clone()));
                self.note(message);
                return None;
            }
        };
        self.last_seen = Some((self.target.clone(), self.scratch.clone()));
        self.theme = theme.clone();
        self.diagnostics.clear();
        Some(theme)
    }

    /// Poll on a background thread for blocking app loops (acme, chat-rs).
    /// The callback runs on the watcher thread for each changed theme.
    pub fn spawn_background<F>(mut self, interval: Duration, mut on_change: F) -> ThemeWatcherHandle
    where
        F: FnMut(Theme) + Send + 'static,
    {
        let interval = if interval.is_zero() { DEFAULT_POLL_INTERVAL } else { interval };
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("r9-theme-watch".into())
            .spawn(move || {
                let slice = Duration::from_millis(20).min(interval);
                while !thread_stop.load(Ordering::Relaxed) {
                    if let Some(theme) = self.poll() {
                        on_change(theme);
                    }
                    let mut slept = Duration::ZERO;
                    while slept < interval && !thread_stop.load(Ordering::Relaxed) {
                        thread::sleep(slice);
                        slept += slice;
                    }
                }
            })
            .ok();
        ThemeWatcherHandle { stop, join }
    }

    fn resolve_target(&mut self) -> Result<bool, String> {
        self.target.clear();
        match &self.source {
            WatchSource::Explicit(path) => {
                self.target.push_str(path);
                Ok(true)
            }
            WatchSource::Active { env_path, root } => {
                if let Some(path) = env_path {
                    self.target.push_str(path);
                    return Ok(true);
                }
                self.pointer_path.clear();
                self.pointer_path.push_str(root);
                self.pointer_path.push_str("/current");
                if let Err(err) =
                    read_bounded(&self.pointer_path, MAX_POINTER_BYTES, &mut self.pointer_scratch)
                {
                    return Err(format!("{}: {err}", self.pointer_path));
                }
                let pointer = match std::str::from_utf8(&self.pointer_scratch) {
                    Ok(pointer) => pointer,
                    Err(_) => return Err(format!("{}: pointer is not UTF-8", self.pointer_path)),
                };
                let id = pointer.trim();
                let Some(digits) = id.strip_prefix("gen-") else {
                    return Err(format!("{}: invalid generation {id:?}", self.pointer_path));
                };
                if !(4..=10).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(format!("{}: invalid generation {id:?}", self.pointer_path));
                }
                self.target.push_str(root);
                self.target.push_str("/generations/");
                self.target.push_str(id);
                self.target.push_str("/svc/desktop.cfg");
                Ok(true)
            }
        }
    }

    fn note(&mut self, message: String) {
        if self.diagnostics.last().map(String::as_str) == Some(message.as_str()) {
            return;
        }
        if self.diagnostics.len() >= MAX_DIAGNOSTICS {
            self.diagnostics.remove(0);
        }
        self.diagnostics.push(message);
    }
}

/// Background polling handle returned by [`ThemeWatcher::spawn_background`].
pub struct ThemeWatcherHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl ThemeWatcherHandle {
    pub fn is_running(&self) -> bool {
        self.join.is_some() && !self.stop.load(Ordering::Relaxed)
    }

    /// Stop polling and wait for the watcher thread to exit.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for ThemeWatcherHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_bounded(path: &str, max: usize, out: &mut Vec<u8>) -> Result<(), ReadError> {
    out.clear();
    let file = File::open(path)?;
    let mut limited = file.take(max as u64 + 1);
    limited.read_to_end(out)?;
    if out.len() > max {
        out.clear();
        return Err(ReadError::TooLarge);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_source_prefers_configured_env_path_over_root_pointer() {
        let mut watcher = ThemeWatcher::new(WatchSource::Active {
            env_path: Some("/tmp/r9-explicit.cfg".into()),
            root: "/cfg/r9".into(),
        });
        assert!(watcher.resolve_target().unwrap());
        assert_eq!(watcher.target, "/tmp/r9-explicit.cfg");
    }
}
