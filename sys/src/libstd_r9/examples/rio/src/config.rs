//! Desktop configuration: source selection, bounded loading and the live
//! reload model (design §3.4–§3.6).  Pure and clock-injected; the event loop
//! owns I/O scheduling and decides when the pointer is neutral.

use std::collections::VecDeque;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};

use r9_desktop_config::{
    CodecError, DesktopSettings, LaunchMeta, MAX_FILE_BYTES, ResolvedDesktop, decode, resolve,
    validate_guest_path,
};

pub const DEFAULT_ROOT: &str = "/cfg/r9";
pub const CONFIG_ENV: &str = "R9_RIO_CONFIG";
pub const POLL_INTERVAL_MS: u64 = 1000;
pub const MAX_POINTER_BYTES: usize = 32;
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
pub const USAGE: &str = "usage: rio [-c desktop.cfg] [--stdio] [--version]";
const REPORT_MEMORY: usize = 32;
const DIAGNOSTIC_BACKLOG: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invocation {
    Version,
    Help,
    Desktop { config: Option<String> },
    Stdio,
    WinShell(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageError;

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(USAGE)
    }
}

/// `--version` and `--help`/`-h` win anywhere, as before; everything else is an exact shape.
pub fn parse_args<S: AsRef<str>>(args: &[S]) -> Result<Invocation, UsageError> {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    if args.contains(&"--version") {
        return Ok(Invocation::Version);
    }
    if args.iter().any(|a| *a == "--help" || *a == "-h") {
        return Ok(Invocation::Help);
    }
    match args.as_slice() {
        [] => Ok(Invocation::Desktop { config: None }),
        ["-c", path] => Ok(Invocation::Desktop { config: Some((*path).to_string()) }),
        ["--stdio"] => Ok(Invocation::Stdio),
        ["--win-shell", srv] => Ok(Invocation::WinShell((*srv).to_string())),
        _ => Err(UsageError),
    }
}

/// `R9_RIO_CONFIG`, with an empty value treated as unset.
pub fn env_override() -> Option<String> {
    std::env::var(CONFIG_ENV).ok().filter(|v| !v.is_empty())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GenId(pub u32);

impl fmt::Display for GenId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "gen-{:04}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerError {
    Malformed,
    NotCanonical,
    OutOfRange,
}

impl fmt::Display for PointerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PointerError::Malformed => "is not gen- followed by 4 to 10 digits",
            PointerError::NotCanonical => "is not canonically zero padded",
            PointerError::OutOfRange => "exceeds the u32 generation range",
        })
    }
}

/// Parses `current`: `gen-` + 4..=10 digits, canonical padding, one optional trailing LF.
pub fn parse_pointer(bytes: &[u8]) -> Result<GenId, PointerError> {
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let digits = body.strip_prefix(b"gen-").ok_or(PointerError::Malformed)?;
    if !(4..=10).contains(&digits.len()) || !digits.iter().all(u8::is_ascii_digit) {
        return Err(PointerError::Malformed);
    }
    let value = digits.iter().fold(0u64, |n, d| n * 10 + u64::from(d - b'0'));
    let value = u32::try_from(value).map_err(|_| PointerError::OutOfRange)?;
    let canonical = if value < 10_000 { digits.len() == 4 } else { digits[0] != b'0' };
    if canonical { Ok(GenId(value)) } else { Err(PointerError::NotCanonical) }
}

/// What a followed generation without `svc/desktop.cfg` means.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitPolicy {
    /// Classic only when `service.manifest` is readable and declares no `rio` unit.
    #[default]
    Manifest,
    Required,
    Optional,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CfgRoot {
    root: String,
    unit_policy: UnitPolicy,
}

impl Default for CfgRoot {
    fn default() -> Self {
        CfgRoot::new(DEFAULT_ROOT)
    }
}

impl CfgRoot {
    pub fn new(root: impl Into<String>) -> Self {
        CfgRoot { root: root.into(), unit_policy: UnitPolicy::default() }
    }

    pub fn with_unit_policy(mut self, unit_policy: UnitPolicy) -> Self {
        self.unit_policy = unit_policy;
        self
    }

    pub fn current_path(&self) -> String {
        format!("{}/current", self.root)
    }

    pub fn generation_dir(&self, id: GenId) -> String {
        format!("{}/generations/{id}", self.root)
    }

    pub fn desktop_cfg(&self, id: GenId) -> String {
        format!("{}/svc/desktop.cfg", self.generation_dir(id))
    }

    pub fn manifest_path(&self, id: GenId) -> String {
        format!("{}/service.manifest", self.generation_dir(id))
    }

    fn declares_desktop(&self, fs: &dyn ConfigFs, id: GenId) -> bool {
        match self.unit_policy {
            UnitPolicy::Required => true,
            UnitPolicy::Optional => false,
            UnitPolicy::Manifest => read_bounded(fs, &self.manifest_path(id), MAX_MANIFEST_BYTES)
                .map_or(true, |m| {
                    String::from_utf8_lossy(&m).lines().any(|line| {
                        line.trim()
                            .strip_prefix("UNIT ")
                            .is_some_and(|rest| rest.split_whitespace().any(|f| f == "id=rio"))
                    })
                }),
        }
    }
}

/// File access seam; `open` must report absence as `ErrorKind::NotFound`.
pub trait ConfigFs {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + '_>>;
    fn exists(&self, path: &str) -> bool;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StdFs;

impl ConfigFs for StdFs {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + '_>> {
        Ok(Box::new(File::open(path)?))
    }

    fn exists(&self, path: &str) -> bool {
        std::fs::metadata(path).is_ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadFailure {
    NotFound,
    TooLarge,
    Io(String),
}

impl fmt::Display for ReadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadFailure::NotFound => f.write_str("not found"),
            ReadFailure::TooLarge => f.write_str("too large"),
            ReadFailure::Io(e) => f.write_str(e),
        }
    }
}

/// Reads at most `limit + 1` bytes, so oversize input fails without being read in full.
pub fn read_bounded(fs: &dyn ConfigFs, path: &str, limit: usize) -> Result<Vec<u8>, ReadFailure> {
    let reader = fs.open(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => ReadFailure::NotFound,
        _ => ReadFailure::Io(e.to_string()),
    })?;
    let mut data = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| ReadFailure::Io(e.to_string()))?;
    if data.len() > limit {
        return Err(ReadFailure::TooLarge);
    }
    Ok(data)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PointerState {
    Absent,
    Unreadable(String),
    Invalid(PointerError),
    Current(GenId),
}

pub fn read_pointer(fs: &dyn ConfigFs, root: &CfgRoot) -> PointerState {
    match read_bounded(fs, &root.current_path(), MAX_POINTER_BYTES) {
        Err(ReadFailure::NotFound) => PointerState::Absent,
        Err(ReadFailure::TooLarge) => PointerState::Invalid(PointerError::Malformed),
        Err(ReadFailure::Io(e)) => PointerState::Unreadable(e),
        Ok(bytes) => match parse_pointer(&bytes) {
            Ok(id) => PointerState::Current(id),
            Err(e) => PointerState::Invalid(e),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinOrigin {
    Cli,
    Env,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Pinned { path: String, origin: PinOrigin },
    FollowCurrent,
}

/// `-c` > `R9_RIO_CONFIG` > `current`; a `-c` naming the current generation's file follows.
pub fn select(
    cli: Option<&str>,
    env: Option<&str>,
    fs: &dyn ConfigFs,
    root: &CfgRoot,
) -> Selection {
    if let Some(path) = cli {
        if let PointerState::Current(id) = read_pointer(fs, root)
            && path == root.desktop_cfg(id)
        {
            return Selection::FollowCurrent;
        }
        return Selection::Pinned { path: path.to_string(), origin: PinOrigin::Cli };
    }
    match env.filter(|p| !p.is_empty()) {
        Some(path) => Selection::Pinned { path: path.to_string(), origin: PinOrigin::Env },
        None => Selection::FollowCurrent,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotSource {
    Builtin,
    Pinned(String),
    Generation(GenId),
}

/// One complete, immutable configuration ready to swap in between frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub source: SnapshotSource,
    pub resolved: ResolvedDesktop,
    /// Startup-only launch metadata; reloads never replay it.
    pub launch: Option<LaunchMeta>,
    pub legacy: bool,
    /// FNV-1a of the file bytes, 0 for built-in classic.
    pub revision: u64,
}

impl Snapshot {
    pub fn classic(source: SnapshotSource) -> Self {
        Snapshot {
            source,
            resolved: resolve(&DesktopSettings::default()),
            launch: None,
            legacy: false,
            revision: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    BadPath(String),
    Read { path: String, failure: ReadFailure },
    Pointer(PointerState),
    MissingGeneration(GenId),
    MissingUnitFile(GenId),
    Codec { path: String, error: CodecError },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::BadPath(p) => write!(f, "{p:?} is not an absolute guest path"),
            LoadError::Read { path, failure } => write!(f, "{path}: {failure}"),
            LoadError::Pointer(PointerState::Invalid(e)) => write!(f, "current pointer {e}"),
            LoadError::Pointer(PointerState::Unreadable(e)) => write!(f, "current pointer: {e}"),
            LoadError::Pointer(_) => f.write_str("current pointer unusable"),
            LoadError::MissingGeneration(id) => write!(f, "{id} does not exist"),
            LoadError::MissingUnitFile(id) => write!(f, "{id} declares rio but has no desktop.cfg"),
            LoadError::Codec { path, error } => write!(f, "{path}: {error}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Pinned(String),
    Pointer(PointerState),
}

/// A self-contained load job; `prepare` may run off the event loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReloadRequest {
    pub token: u64,
    pub explicit: bool,
    target: Target,
    root: CfgRoot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedSnapshot<A> {
    pub token: u64,
    pub explicit: bool,
    pub snapshot: Snapshot,
    pub assets: A,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedPrepare {
    pub token: u64,
    pub explicit: bool,
    /// Deduplication key over source label and revision.
    pub key: u64,
    pub label: String,
    pub error: LoadError,
}

pub type Prepared<A> = Result<PreparedSnapshot<A>, Box<FailedPrepare>>;

impl ReloadRequest {
    /// Reads, decodes and resolves; `assets` runs only on a successful snapshot.
    pub fn prepare<A>(
        &self,
        fs: &dyn ConfigFs,
        assets: impl FnOnce(&Snapshot) -> A,
    ) -> Prepared<A> {
        match self.load(fs) {
            Ok(snapshot) => {
                let assets = assets(&snapshot);
                Ok(PreparedSnapshot {
                    token: self.token,
                    explicit: self.explicit,
                    snapshot,
                    assets,
                })
            }
            Err((revision, error)) => {
                let label = self.label();
                let mut key = fnv(FNV_OFFSET, label.as_bytes());
                key = fnv(key, &revision.to_le_bytes());
                Err(Box::new(FailedPrepare {
                    token: self.token,
                    explicit: self.explicit,
                    key,
                    label,
                    error,
                }))
            }
        }
    }

    fn label(&self) -> String {
        match &self.target {
            Target::Pinned(path) => path.clone(),
            Target::Pointer(PointerState::Current(id)) => id.to_string(),
            Target::Pointer(_) => self.root.current_path(),
        }
    }

    fn load(&self, fs: &dyn ConfigFs) -> Result<Snapshot, (u64, LoadError)> {
        let plain = |error: LoadError| (fnv(FNV_OFFSET, error.to_string().as_bytes()), error);
        match &self.target {
            Target::Pinned(path) => {
                if !validate_guest_path(path) {
                    return Err(plain(LoadError::BadPath(path.clone())));
                }
                let bytes = read_bounded(fs, path, MAX_FILE_BYTES)
                    .map_err(|failure| plain(LoadError::Read { path: path.clone(), failure }))?;
                from_bytes(SnapshotSource::Pinned(path.clone()), path, &bytes)
            }
            Target::Pointer(PointerState::Absent) => Ok(Snapshot::classic(SnapshotSource::Builtin)),
            Target::Pointer(state @ (PointerState::Invalid(_) | PointerState::Unreadable(_))) => {
                Err(plain(LoadError::Pointer(state.clone())))
            }
            Target::Pointer(PointerState::Current(id)) => {
                let id = *id;
                if !fs.exists(&self.root.generation_dir(id)) {
                    return Err(plain(LoadError::MissingGeneration(id)));
                }
                let path = self.root.desktop_cfg(id);
                match read_bounded(fs, &path, MAX_FILE_BYTES) {
                    Ok(bytes) => from_bytes(SnapshotSource::Generation(id), &path, &bytes),
                    Err(ReadFailure::NotFound) if !self.root.declares_desktop(fs, id) => {
                        Ok(Snapshot::classic(SnapshotSource::Generation(id)))
                    }
                    Err(ReadFailure::NotFound) => Err(plain(LoadError::MissingUnitFile(id))),
                    Err(failure) => Err(plain(LoadError::Read { path, failure })),
                }
            }
        }
    }
}

fn from_bytes(
    source: SnapshotSource,
    path: &str,
    bytes: &[u8],
) -> Result<Snapshot, (u64, LoadError)> {
    let revision = fnv(FNV_OFFSET, bytes);
    let file = decode(bytes)
        .map_err(|error| (revision, LoadError::Codec { path: path.to_string(), error }))?;
    Ok(Snapshot {
        source,
        resolved: resolve(&file.settings),
        launch: Some(file.launch),
        legacy: file.legacy,
        revision,
    })
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv(mut hash: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfferOutcome {
    /// Older than the latest request; discarded.
    Stale,
    /// Identical to the active snapshot after a poll; nothing to do.
    Unchanged,
    /// Waiting for `try_activate`.
    Staged,
    /// Last good snapshot kept; reported once per source and revision.
    Rejected(LoadError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activation<A> {
    pub assets: A,
    /// Explicit reload: caches such as the wallpaper should be invalidated.
    pub retry_assets: bool,
    pub style_changed: bool,
    pub launch_changed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatcherStats {
    pub requests: u64,
    pub activations: u64,
    pub deferrals: u64,
    pub stale: u64,
    pub rejected: u64,
    pub reports: u64,
    pub remembered_reports: usize,
    pub queued_diagnostics: usize,
    pub pending: bool,
}

/// A read of `current` the event loop hands to a worker; it holds no handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerProbe {
    pub explicit: bool,
    root: CfgRoot,
}

impl PointerProbe {
    /// The only filesystem access of a poll; runs off the event loop.
    pub fn read(&self, fs: &dyn ConfigFs) -> PointerReading {
        PointerReading { explicit: self.explicit, state: read_pointer(fs, &self.root) }
    }
}

/// A probe's result, fed back to [`ConfigWatcher::observe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerReading {
    pub explicit: bool,
    pub state: PointerState,
}

/// What an explicit reload needs next: a load job, or first a pointer read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReloadStep {
    Load(ReloadRequest),
    Probe(PointerProbe),
}

/// Owns the active snapshot and at most one staged replacement.
pub struct ConfigWatcher<A = ()> {
    root: CfgRoot,
    selection: Selection,
    active: Snapshot,
    pending: Option<PreparedSnapshot<A>>,
    latest: u64,
    seen: Option<PointerState>,
    next_poll: u64,
    probing: bool,
    reported: VecDeque<u64>,
    diagnostics: VecDeque<String>,
    stats: WatcherStats,
}

impl<A> ConfigWatcher<A> {
    /// Loads synchronously; any failure starts classic and is reported once.
    pub fn start(
        fs: &dyn ConfigFs,
        root: CfgRoot,
        selection: Selection,
        now_ms: u64,
        mut assets: impl FnMut(&Snapshot) -> A,
    ) -> (Self, A) {
        let mut watcher = ConfigWatcher {
            root,
            selection,
            active: Snapshot::classic(SnapshotSource::Builtin),
            pending: None,
            latest: 0,
            seen: None,
            next_poll: now_ms.saturating_add(POLL_INTERVAL_MS),
            probing: false,
            reported: VecDeque::new(),
            diagnostics: VecDeque::new(),
            stats: WatcherStats::default(),
        };
        let request = watcher.issue(fs, false);
        let prepared = match request.prepare(fs, &mut assets) {
            Ok(prepared) => {
                watcher.active = prepared.snapshot;
                prepared.assets
            }
            Err(failed) => {
                watcher.report(&failed, "using classic");
                assets(&watcher.active)
            }
        };
        (watcher, prepared)
    }

    pub fn active(&self) -> &Snapshot {
        &self.active
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Next poll time while following `current`; `None` when pinned or a probe is outstanding.
    pub fn next_deadline(&self) -> Option<u64> {
        (matches!(self.selection, Selection::FollowCurrent) && !self.probing).then_some(self.next_poll)
    }

    /// Synchronous [`Self::poll_probe`] + [`Self::observe`], for callers that may block.
    pub fn poll(&mut self, fs: &dyn ConfigFs, now_ms: u64) -> Option<ReloadRequest> {
        let probe = self.poll_probe(now_ms)?;
        self.observe(probe.read(fs))
    }

    /// A due periodic read of `current`, at most one outstanding; does no I/O itself.
    pub fn poll_probe(&mut self, now_ms: u64) -> Option<PointerProbe> {
        if self.selection != Selection::FollowCurrent || self.probing || now_ms < self.next_poll {
            return None;
        }
        self.next_poll = now_ms.saturating_add(POLL_INTERVAL_MS);
        self.probing = true;
        Some(PointerProbe { explicit: false, root: self.root.clone() })
    }

    /// Requests a load when a periodic reading changed, and always for an explicit one.
    pub fn observe(&mut self, reading: PointerReading) -> Option<ReloadRequest> {
        if !reading.explicit {
            self.probing = false;
            if self.seen.as_ref() == Some(&reading.state) {
                return None;
            }
        }
        Some(self.request(Target::Pointer(reading.state), reading.explicit))
    }

    /// The menu `reload` action without I/O: pinned sources load directly, followed ones probe first.
    pub fn reload(&mut self) -> ReloadStep {
        match &self.selection {
            Selection::Pinned { path, .. } => {
                ReloadStep::Load(self.request(Target::Pinned(path.clone()), true))
            }
            Selection::FollowCurrent => {
                ReloadStep::Probe(PointerProbe { explicit: true, root: self.root.clone() })
            }
        }
    }

    /// Synchronous [`Self::reload`]: reread the selected source and retry assets.
    pub fn request_reload(&mut self, fs: &dyn ConfigFs) -> ReloadRequest {
        self.issue(fs, true)
    }

    pub fn offer(&mut self, result: Prepared<A>) -> OfferOutcome {
        let token = match &result {
            Ok(p) => p.token,
            Err(f) => f.token,
        };
        if token != self.latest {
            self.stats.stale += 1;
            return OfferOutcome::Stale;
        }
        self.pending = None;
        match result {
            Err(failed) => {
                self.stats.rejected += 1;
                self.report(&failed, "keeping last good configuration");
                OfferOutcome::Rejected(failed.error)
            }
            Ok(p) if !p.explicit && p.snapshot == self.active => OfferOutcome::Unchanged,
            Ok(p) => {
                self.pending = Some(p);
                OfferOutcome::Staged
            }
        }
    }

    /// Commits the staged snapshot only between gestures; O(1) and never blocks input.
    pub fn try_activate(
        &mut self,
        pointer_neutral: bool,
        modal_active: bool,
    ) -> Option<Activation<A>> {
        if self.pending.as_ref()?.token != self.latest {
            self.pending = None;
            self.stats.stale += 1;
            return None;
        }
        if !pointer_neutral || modal_active {
            self.stats.deferrals += 1;
            return None;
        }
        let next = self.pending.take()?;
        let previous = std::mem::replace(&mut self.active, next.snapshot);
        self.stats.activations += 1;
        Some(Activation {
            assets: next.assets,
            retry_assets: next.explicit,
            style_changed: previous.resolved != self.active.resolved,
            launch_changed: previous.launch != self.active.launch,
        })
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        self.diagnostics.drain(..).collect()
    }

    pub fn stats(&self) -> WatcherStats {
        WatcherStats {
            remembered_reports: self.reported.len(),
            queued_diagnostics: self.diagnostics.len(),
            pending: self.pending.is_some(),
            ..self.stats
        }
    }

    fn issue(&mut self, fs: &dyn ConfigFs, explicit: bool) -> ReloadRequest {
        let target = match &self.selection {
            Selection::Pinned { path, .. } => Target::Pinned(path.clone()),
            Selection::FollowCurrent => Target::Pointer(read_pointer(fs, &self.root)),
        };
        self.request(target, explicit)
    }

    fn request(&mut self, target: Target, explicit: bool) -> ReloadRequest {
        if let Target::Pointer(state) = &target {
            self.seen = Some(state.clone());
        }
        self.latest += 1;
        self.stats.requests += 1;
        ReloadRequest { token: self.latest, explicit, target, root: self.root.clone() }
    }

    fn report(&mut self, failed: &FailedPrepare, consequence: &str) {
        if self.reported.contains(&failed.key) {
            return;
        }
        if self.reported.len() == REPORT_MEMORY {
            self.reported.pop_front();
        }
        self.reported.push_back(failed.key);
        if self.diagnostics.len() == DIAGNOSTIC_BACKLOG {
            self.diagnostics.pop_front();
        }
        self.diagnostics
            .push_back(format!("desktop config {}: {}; {consequence}", failed.label, failed.error));
        self.stats.reports += 1;
    }
}
