#![forbid(unsafe_code)]

//! Supervisor reconciliation and watchdog state machines.
//!
//! The planner is pure.  [`HostProcessLauncher`] is the one live adapter: it
//! validates the 96-byte argv ceiling and spawns through `std::process`; host
//! tests use [`MockProcessLauncher`] instead.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::generation::{MAX_SAFE_ARGV_LEN, UnitKind, UnitSpec};

/// Watchdog ceiling, matching the documented one-hour clamp.
pub const MAX_WATCHDOG_SECS: u64 = 3600;

/// Where the resident supervisor posts the client end of its control pipe.
pub const SUPERVISOR_SRV_PATH: &str = "/srv/r9-sup.ctl";

/// A test's watchdog is never shorter than this.
pub const MIN_WATCHDOG_SECS: u64 = 5;

/// What `test` reverts after when `--revert-after` is not given.
pub const DEFAULT_WATCHDOG_SECS: u64 = 120;

/// One maintenance tick of the resident supervisor.
pub const SUPERVISOR_TICK: Duration = Duration::from_secs(1);

/// How long after its last start a crashed unit is left before it is
/// respawned.  A unit that falls over at once would otherwise be relaunched
/// on every tick, and each relaunch writes its line wherever its log goes:
/// on a Fossil root that is seven 64 KiB blocks a second.
pub const RESTART_BACKOFF_SECS: u64 = 30;

/// The watchdog a `TEST` line asks for, inside the clamp.
pub fn clamp_watchdog_secs(secs: u64) -> u64 {
    secs.clamp(MIN_WATCHDOG_SECS, MAX_WATCHDOG_SECS)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SupervisorError {
    DuplicateUnitId { side: &'static str, id: String },
    TestPending,
    NoCurrentGeneration,
    AlreadyCurrent(String),
    StartFailed { id: String, message: String },
    StopFailed { id: String, message: String },
    StatusFailed { id: String, message: String },
    RestartFailed { id: String, message: String },
    ReconcileFailed { message: String, restored: bool, restore_errors: Vec<String> },
    InvalidCommand { line: String, reason: String },
    GenerationUnavailable { gen_id: String, message: String },
    BindFailed { gen_id: String, message: String },
    PointerFailed { gen_id: String, message: String },
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateUnitId { side, id } => {
                write!(f, "{side} unit list contains duplicate id '{id}'")
            }
            Self::TestPending => write!(f, "a test watchdog is already pending"),
            Self::NoCurrentGeneration => write!(f, "no current generation is active"),
            Self::AlreadyCurrent(id) => write!(f, "generation '{id}' is already current"),
            Self::StartFailed { id, message } => {
                write!(f, "failed to start unit '{id}': {message}")
            }
            Self::StopFailed { id, message } => {
                write!(f, "failed to stop unit '{id}': {message}")
            }
            Self::StatusFailed { id, message } => {
                write!(f, "failed to query unit '{id}': {message}")
            }
            Self::RestartFailed { id, message } => {
                write!(f, "failed to restart crashed unit '{id}': {message}")
            }
            Self::ReconcileFailed { message, restored, restore_errors } => {
                write!(
                    f,
                    "reconciliation failed: {message}; restored={restored}; restore_errors={}",
                    restore_errors.join("; ")
                )
            }
            Self::InvalidCommand { line, reason } => {
                write!(f, "invalid command '{line}': {reason}")
            }
            Self::GenerationUnavailable { gen_id, message } => {
                write!(f, "generation '{gen_id}': {message}")
            }
            Self::BindFailed { gen_id, message } => {
                write!(f, "cannot bind the binaries of generation '{gen_id}': {message}")
            }
            Self::PointerFailed { gen_id, message } => {
                write!(f, "cannot make generation '{gen_id}' current: {message}")
            }
        }
    }
}

impl std::error::Error for SupervisorError {}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SessionChange {
    Added,
    Changed,
    Removed,
}

/// A session-owned unit whose change the logged-in session applies itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPending {
    pub id: String,
    pub change: SessionChange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcilePlan {
    pub kept: Vec<String>,
    pub stopped: Vec<String>,
    pub reloaded: Vec<UnitSpec>,
    pub started: Vec<UnitSpec>,
    pub session_pending: Vec<SessionPending>,
}

/// Units whose open FIDs and `/srv` descriptors must survive a config change.
pub fn is_stateful_unit(id: &str) -> bool {
    id == "venti" || id.starts_with("fossil") || id.starts_with("exportfs")
}

/// The native desktop belongs to the logged-in session, which follows
/// `/cfg/r9/current` itself; the supervisor never spawns, stops or restarts it.
pub fn is_session_owned(id: &str) -> bool {
    id == "rio"
}

/// Computes the minimal transition between two unit manifests.
///
/// Unchanged `(id, unit_hash)` pairs are untouched.  A modified stateful
/// `venti`/`fossil`/`exportfs` unit is reloaded in place, never stopped.  A
/// session-owned unit that was added, changed or removed is only reported in
/// `session_pending`.  All other changed units restart.  Beacons stop before
/// daemons, daemons start before beacons, and each class is ordered by unit ID.
pub fn compute_reconcile_plan(
    active: &[UnitSpec],
    desired: &[UnitSpec],
) -> Result<ReconcilePlan, SupervisorError> {
    reject_duplicates(active, "active")?;
    reject_duplicates(desired, "desired")?;

    let active_map: BTreeMap<&str, &UnitSpec> =
        active.iter().map(|unit| (unit.id.as_str(), unit)).collect();
    let desired_map: BTreeMap<&str, &UnitSpec> =
        desired.iter().map(|unit| (unit.id.as_str(), unit)).collect();

    let mut kept = Vec::new();
    let mut stop_beacons = Vec::new();
    let mut stop_daemons = Vec::new();
    let mut reloaded = Vec::new();
    let mut session_pending = Vec::new();
    let mut pend =
        |id: &str, change| session_pending.push(SessionPending { id: id.to_owned(), change });
    for old in active {
        match desired_map.get(old.id.as_str()) {
            Some(new) if new.unit_hash == old.unit_hash => kept.push(old.id.clone()),
            Some(_) if is_session_owned(&old.id) => pend(&old.id, SessionChange::Changed),
            None if is_session_owned(&old.id) => pend(&old.id, SessionChange::Removed),
            Some(new) if is_stateful_unit(&old.id) => reloaded.push((*new).clone()),
            _ => match old.kind {
                UnitKind::Beacon => stop_beacons.push(old.id.clone()),
                UnitKind::Daemon => stop_daemons.push(old.id.clone()),
            },
        }
    }

    let mut start_daemons = Vec::new();
    let mut start_beacons = Vec::new();
    for new in desired {
        if is_session_owned(&new.id) {
            if !active_map.contains_key(new.id.as_str()) {
                pend(&new.id, SessionChange::Added);
            }
            continue;
        }
        let unchanged =
            active_map.get(new.id.as_str()).is_some_and(|old| old.unit_hash == new.unit_hash);
        let reloaded_in_place =
            active_map.contains_key(new.id.as_str()) && is_stateful_unit(&new.id);
        if !unchanged && !reloaded_in_place {
            match new.kind {
                UnitKind::Daemon => start_daemons.push(new.clone()),
                UnitKind::Beacon => start_beacons.push(new.clone()),
            }
        }
    }

    kept.sort();
    stop_beacons.sort();
    stop_daemons.sort();
    reloaded.sort_by(|left, right| left.id.cmp(&right.id));
    start_daemons.sort_by(|left, right| left.id.cmp(&right.id));
    start_beacons.sort_by(|left, right| left.id.cmp(&right.id));

    session_pending.sort_by(|left, right| left.id.cmp(&right.id));

    let mut stopped = stop_beacons;
    stopped.extend(stop_daemons);
    let mut started = start_daemons;
    started.extend(start_beacons);
    Ok(ReconcilePlan { kept, stopped, reloaded, started, session_pending })
}

fn reject_duplicates(units: &[UnitSpec], side: &'static str) -> Result<(), SupervisorError> {
    let mut ids = BTreeSet::new();
    for unit in units {
        if !ids.insert(unit.id.as_str()) {
            return Err(SupervisorError::DuplicateUnitId { side, id: unit.id.clone() });
        }
    }
    Ok(())
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ProcessStatus {
    Running,
    Stopped,
    Crashed,
}

pub trait ProcessLauncher {
    fn start(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError>;
    fn stop(&mut self, id: &str) -> Result<(), SupervisorError>;
    fn status(&mut self, id: &str) -> Result<ProcessStatus, SupervisorError>;

    fn reload(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError> {
        self.stop(&spec.id)?;
        self.start(spec)
    }

    fn restart(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError> {
        self.stop(&spec.id)?;
        self.start(spec)
    }
}

#[derive(Clone, Debug, Default)]
pub struct MockProcessLauncher {
    running: BTreeSet<String>,
    crashed: BTreeSet<String>,
    fail_start: BTreeSet<String>,
    fail_stop: BTreeSet<String>,
    start_order: Vec<String>,
    stop_order: Vec<String>,
    reload_order: Vec<String>,
}

impl MockProcessLauncher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fail_next_start(&mut self, id: &str) {
        self.fail_start.insert(id.to_owned());
    }

    pub fn fail_next_stop(&mut self, id: &str) {
        self.fail_stop.insert(id.to_owned());
    }

    pub fn crash(&mut self, id: &str) {
        self.running.remove(id);
        self.crashed.insert(id.to_owned());
    }

    pub fn running_ids(&self) -> Vec<String> {
        self.running.iter().cloned().collect()
    }

    pub fn crashed_ids(&self) -> Vec<String> {
        self.crashed.iter().cloned().collect()
    }

    pub fn start_order(&self) -> &[String] {
        &self.start_order
    }

    pub fn stop_order(&self) -> &[String] {
        &self.stop_order
    }

    pub fn reload_order(&self) -> &[String] {
        &self.reload_order
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.running.contains(id)
    }
}

impl ProcessLauncher for MockProcessLauncher {
    fn start(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError> {
        if self.fail_start.remove(&spec.id) {
            return Err(SupervisorError::StartFailed {
                id: spec.id.clone(),
                message: "injected start failure".to_owned(),
            });
        }
        if self.running.contains(&spec.id) {
            return Ok(());
        }
        self.crashed.remove(&spec.id);
        self.running.insert(spec.id.clone());
        self.start_order.push(spec.id.clone());
        Ok(())
    }

    fn stop(&mut self, id: &str) -> Result<(), SupervisorError> {
        if self.fail_stop.remove(id) {
            return Err(SupervisorError::StopFailed {
                id: id.to_owned(),
                message: "injected stop failure".to_owned(),
            });
        }
        self.crashed.remove(id);
        if self.running.remove(id) {
            self.stop_order.push(id.to_owned());
        }
        Ok(())
    }

    fn reload(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError> {
        self.crashed.remove(&spec.id);
        self.running.insert(spec.id.clone());
        self.reload_order.push(spec.id.clone());
        Ok(())
    }

    fn status(&mut self, id: &str) -> Result<ProcessStatus, SupervisorError> {
        if self.crashed.contains(id) {
            Ok(ProcessStatus::Crashed)
        } else if self.running.contains(id) {
            Ok(ProcessStatus::Running)
        } else {
            Ok(ProcessStatus::Stopped)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileReport {
    pub gen_id: String,
    pub kept: Vec<String>,
    pub stopped: Vec<String>,
    pub reloaded: Vec<String>,
    pub started: Vec<String>,
    pub session_pending: Vec<SessionPending>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingTest {
    pub target: String,
    pub previous: String,
    pub deadline: u64,
    pub previous_units: Vec<UnitSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickOutcome {
    pub restarted: Vec<String>,
    pub rolled_back: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingStatus {
    pub target: String,
    pub previous: String,
    pub deadline: u64,
    pub remaining_secs: u64,
}

/// `desired` is the generation last requested; `current` is the one whose
/// units were acknowledged as applied; `session_pending` is the generation the
/// logged-in desktop session has yet to acknowledge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusReport {
    pub current: Option<String>,
    pub desired: Option<String>,
    pub previous: Option<String>,
    pub active_units: Vec<String>,
    pub pending: Option<PendingStatus>,
    pub session_pending: Option<String>,
}

impl fmt::Display for StatusReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let current = self.current.as_deref().unwrap_or("-");
        let desired = self.desired.as_deref().unwrap_or("-");
        let previous = self.previous.as_deref().unwrap_or("-");
        let session = match &self.session_pending {
            Some(gen_id) => format!("pending({gen_id})"),
            None => "synced".to_owned(),
        };
        let state = match &self.pending {
            Some(pending) => format!(
                "testing(revert_to={},deadline={},remaining={})",
                pending.previous, pending.deadline, pending.remaining_secs
            ),
            None => "stable".to_owned(),
        };
        write!(
            f,
            "gen={current} desired={desired} previous={previous} state={state} \
             session={session} units={}",
            self.active_units.join(",")
        )
    }
}

pub struct SupervisorState<B: ProcessLauncher> {
    backend: B,
    active: BTreeMap<String, UnitSpec>,
    current: Option<String>,
    desired: Option<String>,
    previous: Option<String>,
    pending_test: Option<PendingTest>,
    session_pending: Option<String>,
    /// The resident's clock, seconds since it started, when it has one: the
    /// time a start is recorded at.  A state without one restarts a crashed
    /// unit on the next tick, as a host test's does.
    clock: Option<u64>,
    /// When each unit was last started, for those started with a clock.
    started_at: BTreeMap<String, u64>,
    /// How many times a tick has respawned each unit since a plan last
    /// started it.
    restarts: BTreeMap<String, u32>,
}

impl<B: ProcessLauncher> SupervisorState<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            active: BTreeMap::new(),
            current: None,
            desired: None,
            previous: None,
            pending_test: None,
            session_pending: None,
            clock: None,
            started_at: BTreeMap::new(),
            restarts: BTreeMap::new(),
        }
    }

    /// The resident's clock, in seconds since it started.  The resident sets
    /// it before its first activation and on every command and tick.
    pub fn set_clock(&mut self, now: u64) {
        self.clock = Some(now);
    }

    /// How many times a tick has respawned `id` since a plan last started
    /// it: 0 for a unit that has not fallen over, or that is not held.
    pub fn restart_count(&self, id: &str) -> u32 {
        self.restarts.get(id).copied().unwrap_or(0)
    }

    /// Adopts `units` of an already-running generation without starting,
    /// stopping or restarting any process.
    pub fn seeded(backend: B, gen_id: &str, units: &[UnitSpec]) -> Self {
        let mut state = Self::new(backend);
        state.active = units.iter().map(|unit| (unit.id.clone(), unit.clone())).collect();
        state.current = Some(gen_id.to_owned());
        state.desired = Some(gen_id.to_owned());
        state
    }

    pub fn desired_generation(&self) -> Option<&str> {
        self.desired.as_deref()
    }

    pub fn session_pending_generation(&self) -> Option<&str> {
        self.session_pending.as_deref()
    }

    /// Records that the logged-in session has reloaded `gen_id`; stale acks are ignored.
    pub fn acknowledge_session(&mut self, gen_id: &str) -> bool {
        if self.session_pending.as_deref() != Some(gen_id) {
            return false;
        }
        self.session_pending = None;
        true
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn current_generation(&self) -> Option<&str> {
        self.current.as_deref()
    }

    pub fn previous_generation(&self) -> Option<&str> {
        self.previous.as_deref()
    }

    pub fn pending_test(&self) -> Option<&PendingTest> {
        self.pending_test.as_ref()
    }

    pub fn active_specs(&self) -> Vec<UnitSpec> {
        self.active.values().cloned().collect()
    }

    pub fn active_ids(&self) -> Vec<String> {
        self.active.keys().cloned().collect()
    }

    pub fn switch(
        &mut self,
        gen_id: &str,
        desired: &[UnitSpec],
    ) -> Result<ReconcileReport, SupervisorError> {
        if self.pending_test.is_some() {
            return Err(SupervisorError::TestPending);
        }
        self.desired = Some(gen_id.to_owned());
        let report = self.apply(gen_id, desired)?;
        self.previous = self.current.clone();
        self.current = Some(gen_id.to_owned());
        Ok(report)
    }

    pub fn test(
        &mut self,
        gen_id: &str,
        desired: &[UnitSpec],
        deadline: u64,
    ) -> Result<ReconcileReport, SupervisorError> {
        if self.pending_test.is_some() {
            return Err(SupervisorError::TestPending);
        }
        let previous = self.current.clone().ok_or(SupervisorError::NoCurrentGeneration)?;
        let previous_units = self.active_specs();
        self.desired = Some(gen_id.to_owned());
        let report = self.apply(gen_id, desired)?;
        self.previous = Some(previous.clone());
        self.current = Some(gen_id.to_owned());
        self.pending_test =
            Some(PendingTest { target: gen_id.to_owned(), previous, deadline, previous_units });
        Ok(report)
    }

    pub fn confirm(&mut self, _now: u64) -> Option<String> {
        self.pending_test.take().map(|pending| pending.target)
    }

    pub fn rollback(
        &mut self,
        target: &str,
        desired: &[UnitSpec],
    ) -> Result<ReconcileReport, SupervisorError> {
        if self.pending_test.is_some() {
            return Err(SupervisorError::TestPending);
        }
        if self.current.as_deref() == Some(target) {
            return Err(SupervisorError::AlreadyCurrent(target.to_owned()));
        }
        self.desired = Some(target.to_owned());
        let report = self.apply(target, desired)?;
        self.previous = self.current.clone();
        self.current = Some(target.to_owned());
        Ok(report)
    }

    pub fn tick(&mut self, now: u64) -> Result<TickOutcome, SupervisorError> {
        self.clock = Some(now);
        let mut rolled_back = None;
        if let Some(pending) = self.pending_test.clone()
            && now >= pending.deadline
        {
            self.desired = Some(pending.previous.clone());
            self.apply(&pending.previous, &pending.previous_units)?;
            self.previous = self.current.clone();
            self.current = Some(pending.previous.clone());
            self.pending_test = None;
            rolled_back = Some((pending.target, pending.previous));
        }

        let mut restarted = Vec::new();
        let active: Vec<UnitSpec> =
            self.active.values().filter(|spec| !is_session_owned(&spec.id)).cloned().collect();
        for spec in active {
            match self.backend.status(&spec.id) {
                Ok(ProcessStatus::Crashed) => {
                    // Not before the backoff since its last start: a unit that
                    // cannot start is respawned twice a minute, not twice a breath.
                    let held = self
                        .started_at
                        .get(&spec.id)
                        .is_some_and(|started| now.saturating_sub(*started) < RESTART_BACKOFF_SECS);
                    if held {
                        continue;
                    }
                    self.backend.restart(&spec).map_err(|error| {
                        SupervisorError::RestartFailed {
                            id: spec.id.clone(),
                            message: error.to_string(),
                        }
                    })?;
                    self.note_started(&spec.id);
                    *self.restarts.entry(spec.id.clone()).or_insert(0) += 1;
                    restarted.push(spec.id);
                }
                Ok(_) => {}
                Err(error) => {
                    return Err(SupervisorError::StatusFailed {
                        id: spec.id,
                        message: error.to_string(),
                    });
                }
            }
        }
        Ok(TickOutcome { restarted, rolled_back })
    }

    pub fn status(&self, now: u64) -> StatusReport {
        StatusReport {
            current: self.current.clone(),
            desired: self.desired.clone(),
            previous: self.previous.clone(),
            session_pending: self.session_pending.clone(),
            active_units: self.active.keys().cloned().collect(),
            pending: self.pending_test.as_ref().map(|pending| PendingStatus {
                target: pending.target.clone(),
                previous: pending.previous.clone(),
                deadline: pending.deadline,
                remaining_secs: pending.deadline.saturating_sub(now),
            }),
        }
    }

    fn apply(
        &mut self,
        gen_id: &str,
        desired: &[UnitSpec],
    ) -> Result<ReconcileReport, SupervisorError> {
        let active_specs = self.active_specs();
        let plan = compute_reconcile_plan(&active_specs, desired)?;
        let old_active = self.active.clone();
        if let Err(error) = self.apply_plan(&plan) {
            let (restored, restore_errors) = self.restore_after_failure(&old_active, &plan);
            return Err(SupervisorError::ReconcileFailed {
                message: error.to_string(),
                restored,
                restore_errors,
            });
        }
        self.active = desired.iter().map(|unit| (unit.id.clone(), unit.clone())).collect();
        // The session follows `current`, so an unacknowledged reload moves to this generation.
        if !plan.session_pending.is_empty() || self.session_pending.is_some() {
            self.session_pending = Some(gen_id.to_owned());
        }
        Ok(ReconcileReport {
            gen_id: gen_id.to_owned(),
            kept: plan.kept,
            stopped: plan.stopped,
            reloaded: plan.reloaded.iter().map(|unit| unit.id.clone()).collect(),
            started: plan.started.iter().map(|unit| unit.id.clone()).collect(),
            session_pending: plan.session_pending,
        })
    }

    fn apply_plan(&mut self, plan: &ReconcilePlan) -> Result<(), SupervisorError> {
        for id in &plan.stopped {
            self.backend.stop(id)?;
        }
        for unit in &plan.reloaded {
            self.backend.reload(unit)?;
            self.note_started(&unit.id);
            self.restarts.insert(unit.id.clone(), 0);
        }
        for unit in &plan.started {
            self.backend.start(unit)?;
            self.note_started(&unit.id);
            self.restarts.insert(unit.id.clone(), 0);
        }
        Ok(())
    }

    /// A start counts from the resident's clock, when it has one.
    fn note_started(&mut self, id: &str) {
        if let Some(now) = self.clock {
            self.started_at.insert(id.to_owned(), now);
        }
    }

    fn restore_after_failure(
        &mut self,
        old_active: &BTreeMap<String, UnitSpec>,
        plan: &ReconcilePlan,
    ) -> (bool, Vec<String>) {
        let mut errors = Vec::new();
        for unit in &plan.started {
            if self.backend.status(&unit.id).ok() == Some(ProcessStatus::Running)
                && let Err(error) = self.backend.stop(&unit.id)
            {
                errors.push(error.to_string());
            }
        }
        for unit in old_active.values().filter(|unit| !is_session_owned(&unit.id)) {
            let running = self.backend.status(&unit.id).ok() == Some(ProcessStatus::Running);
            if !running {
                self.note_started(&unit.id);
                self.restarts.insert(unit.id.clone(), 0);
                if let Err(error) = self.backend.start(unit) {
                    errors.push(error.to_string());
                }
            }
        }
        self.active = old_active.clone();
        (errors.is_empty(), errors)
    }
}

/// Rejects any spawn whose binary or argument would exceed Plan r9's
/// 96-byte safe `exec` element ceiling.
pub fn validate_argv_bound(spec: &UnitSpec) -> Result<(), SupervisorError> {
    let too_long = |field: &str, value: &str, length: usize| SupervisorError::StartFailed {
        id: spec.id.clone(),
        message: format!("{field} '{value}' is {length} bytes; safe cap is {MAX_SAFE_ARGV_LEN}"),
    };
    if spec.bin.len() > MAX_SAFE_ARGV_LEN {
        return Err(too_long("binary", &spec.bin, spec.bin.len()));
    }
    for arg in &spec.args {
        if arg.len() > MAX_SAFE_ARGV_LEN {
            return Err(too_long("argument", arg, arg.len()));
        }
    }
    Ok(())
}

/// `std::process`-backed launcher for a live r9 system.  Host tests use
/// [`MockProcessLauncher`] instead, because this one needs real binaries.
#[derive(Debug, Default)]
pub struct HostProcessLauncher {
    children: BTreeMap<String, std::process::Child>,
    log_dir: std::path::PathBuf,
}

impl HostProcessLauncher {
    pub fn new(log_dir: impl Into<std::path::PathBuf>) -> Self {
        Self { children: BTreeMap::new(), log_dir: log_dir.into() }
    }
}

fn refuse_session_owned(spec: &UnitSpec) -> Result<(), SupervisorError> {
    if is_session_owned(&spec.id) {
        return Err(SupervisorError::StartFailed {
            id: spec.id.clone(),
            message: "session-owned unit; the logged-in session follows /cfg/r9/current".to_owned(),
        });
    }
    Ok(())
}

/// Writes the graceful stop note `term\n` to `/proc/<pid>/notepg` under
/// `proc_root` (normally `/proc`).  The note group receives `term`; rc
/// handlers take it as SIGTERM, and a process without a handler exits with
/// the note.  This is the supervisor's stop path (D-20 #14); a unit that
/// does not leave within the grace window is killed.
pub fn send_term_note(proc_root: &str, pid: u32) -> std::io::Result<()> {
    let path = format!("{proc_root}/{pid}/notepg");
    let mut file = std::fs::OpenOptions::new().write(true).open(&path)?;
    file.write_all(b"term\n")?;
    file.flush()
}

/// Makes the log file exist before the unit opens it: Fossil's server
/// buffers a freshly created file's writes until close, so a long-lived
/// unit's log would stay empty until it exited.
fn ensure_log_file(path: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

impl ProcessLauncher for HostProcessLauncher {
    fn start(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError> {
        refuse_session_owned(spec)?;
        validate_argv_bound(spec)?;
        if self.children.contains_key(&spec.id) {
            return Ok(());
        }
        let log_path = self.log_dir.join(format!("{}.log", spec.id));
        ensure_log_file(&log_path).map_err(|e| SupervisorError::StartFailed {
            id: spec.id.clone(),
            message: format!("open {}: {e}", log_path.display()),
        })?;
        let stdout = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| SupervisorError::StartFailed {
                id: spec.id.clone(),
                message: format!("open {}: {e}", log_path.display()),
            })?;
        let stderr = stdout.try_clone().map_err(|e| SupervisorError::StartFailed {
            id: spec.id.clone(),
            message: format!("clone log descriptor: {e}"),
        })?;
        let child = std::process::Command::new(&spec.bin)
            .args(&spec.args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::from(stdout))
            .stderr(std::process::Stdio::from(stderr))
            .spawn()
            .map_err(|e| SupervisorError::StartFailed {
                id: spec.id.clone(),
                message: format!("spawn {}: {e}", spec.bin),
            })?;
        self.children.insert(spec.id.clone(), child);
        Ok(())
    }

    fn stop(&mut self, id: &str) -> Result<(), SupervisorError> {
        let Some(mut child) = self.children.remove(id) else {
            return Ok(());
        };
        let pid = child.id();
        // Graceful group stop first: `/proc/<pid>/notepg` `term` (the
        // design's stop, D-20 #14).  Off r9 `/proc` has no such file and
        // the attempt is a harmless miss; on r9 a unit that ignores term
        // is killed after the grace window.
        let _ = send_term_note("/proc", pid);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
        let result = child.kill().and_then(|()| child.wait().map(|_| ()));
        result.map_err(|e| SupervisorError::StopFailed { id: id.to_owned(), message: e.to_string() })
    }

    fn reload(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError> {
        refuse_session_owned(spec)?;
        // No portable reload signal without libc: a reload is a clean restart.
        self.stop(&spec.id)?;
        self.start(spec)
    }

    fn status(&mut self, id: &str) -> Result<ProcessStatus, SupervisorError> {
        let Some(child) = self.children.get_mut(id) else {
            return Ok(ProcessStatus::Stopped);
        };
        match child.try_wait() {
            Ok(Some(_)) => Ok(ProcessStatus::Crashed),
            Ok(None) => Ok(ProcessStatus::Running),
            Err(e) => {
                Err(SupervisorError::StatusFailed { id: id.to_owned(), message: e.to_string() })
            }
        }
    }
}

// ---- the resident supervisor: one control line in, one reply out ----

/// What the resident supervisor reads and moves besides its units.
pub trait ResidentSystem {
    /// The units of generation `gen_id`, from its `service.manifest`.
    fn units(&self, gen_id: &str) -> Result<Vec<UnitSpec>, SupervisorError>;
    /// Makes `gen_id` the generation `/cfg/r9/current` names.
    fn set_current(&mut self, gen_id: &str) -> Result<(), SupervisorError>;
    /// Puts generation `to`'s binaries where generation `from`'s were, in
    /// the name space this process shares with every shell.
    fn bind_generation(&mut self, from: Option<&str>, to: &str) -> Result<(), SupervisorError>;
}

/// Whether a resident supervisor has posted `/srv/r9-sup.ctl`.
pub fn supervisor_posted() -> bool {
    Path::new(SUPERVISOR_SRV_PATH).exists()
}

/// A field of a reply: the text after `name=`, up to the next space.
pub fn reply_field<'a>(reply: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    reply.split_whitespace().find_map(|word| word.strip_prefix(&prefix))
}

fn report_line(report: &ReconcileReport) -> String {
    format!(
        "gen={} kept={} stopped={} reloaded={} started={} session_pending={}",
        report.gen_id,
        report.kept.len(),
        report.stopped.len(),
        report.reloaded.len(),
        report.started.len(),
        report.session_pending.len()
    )
}

/// `SWITCH gen-NNNN`: the generation's binaries first, so that a unit the
/// plan starts resolves among them; then the units; `/cfg/r9/current` last.
/// A plan that fails puts the previous binaries back under the units that
/// were restored.
fn switch_generation<B: ProcessLauncher, S: ResidentSystem>(
    state: &mut SupervisorState<B>,
    system: &mut S,
    gen_id: &str,
) -> Result<String, SupervisorError> {
    let from = state.current_generation().map(str::to_owned);
    if from.as_deref() == Some(gen_id) {
        // The running generation: no unit moves; the pointer follows.
        system.set_current(gen_id)?;
        let kept = state.active_ids().len();
        let pending = usize::from(state.session_pending_generation().is_some());
        return Ok(format!(
            "gen={gen_id} kept={kept} stopped=0 reloaded=0 started=0 session_pending={pending}"
        ));
    }
    let desired = system.units(gen_id)?;
    system.bind_generation(from.as_deref(), gen_id)?;
    let report = match state.switch(gen_id, &desired) {
        Ok(report) => report,
        Err(error) => {
            if let Some(from) = from.as_deref() {
                let _ = system.bind_generation(Some(gen_id), from);
            }
            return Err(error);
        }
    };
    system.set_current(gen_id)?;
    Ok(report_line(&report))
}

/// `TEST gen-NNNN <secs>`: the generation's units run, `/cfg/r9/current`
/// stays, and the watchdog reverts unless `CONFIRM` comes.
fn test_generation<B: ProcessLauncher, S: ResidentSystem>(
    state: &mut SupervisorState<B>,
    system: &mut S,
    gen_id: &str,
    secs: u64,
    now: u64,
) -> Result<String, SupervisorError> {
    let previous =
        state.current_generation().ok_or(SupervisorError::NoCurrentGeneration)?.to_owned();
    if previous == gen_id {
        return Err(SupervisorError::AlreadyCurrent(gen_id.to_owned()));
    }
    let desired = system.units(gen_id)?;
    system.bind_generation(Some(&previous), gen_id)?;
    let report = match state.test(gen_id, &desired, now.saturating_add(secs)) {
        Ok(report) => report,
        Err(error) => {
            let _ = system.bind_generation(Some(gen_id), &previous);
            return Err(error);
        }
    };
    Ok(format!("{} watchdog={secs}s revert_to={previous}", report_line(&report)))
}

/// One control line's answer without `OK `, or its refusal without `ERR `.
///
/// `SWITCH <gen>`, `TEST <gen> <secs>`, `CONFIRM`, `STATUS` and `QUIT`; the
/// resident's clock is `now`, in seconds.
pub fn ctl_command<B: ProcessLauncher, S: ResidentSystem>(
    state: &mut SupervisorState<B>,
    system: &mut S,
    line: &str,
    now: u64,
) -> Result<String, SupervisorError> {
    state.clock = Some(now);
    let words: Vec<&str> = line.split_whitespace().collect();
    let malformed = SupervisorError::InvalidCommand {
        line: line.to_owned(),
        reason: match words.first().copied() {
            None => "no command".to_owned(),
            Some("SWITCH") => "want SWITCH <generation>".to_owned(),
            Some("TEST") => "want TEST <generation> <seconds>".to_owned(),
            Some(word @ ("CONFIRM" | "STATUS" | "QUIT")) => format!("want {word} alone"),
            Some(word) => format!("unknown supervisor command '{word}'"),
        },
    };
    match words.as_slice() {
        ["SWITCH", generation] => switch_generation(state, system, generation),
        ["TEST", generation, secs] => {
            let secs = secs.parse::<u64>().map_err(|_| SupervisorError::InvalidCommand {
                line: line.to_owned(),
                reason: format!("'{secs}' is not a number of seconds"),
            })?;
            test_generation(state, system, generation, clamp_watchdog_secs(secs), now)
        }
        ["CONFIRM"] => match state.confirm(now) {
            Some(target) => {
                system.set_current(&target)?;
                Ok(format!("confirmed gen={target}"))
            }
            None => {
                Ok(format!("no-pending-watchdog gen={}", state.current_generation().unwrap_or("-")))
            }
        },
        ["STATUS"] => Ok(state.status(now).to_string()),
        ["QUIT"] => Ok(format!("bye gen={}", state.current_generation().unwrap_or("-"))),
        _ => Err(malformed),
    }
}

/// One control line, answered with the line that goes on the wire.
pub fn handle_ctl_command<B: ProcessLauncher, S: ResidentSystem>(
    state: &mut SupervisorState<B>,
    system: &mut S,
    line: &str,
    now: u64,
) -> String {
    match ctl_command(state, system, line, now) {
        Ok(reply) => format!("OK {reply}"),
        Err(error) => format!("ERR {error}"),
    }
}

/// One tick of the resident: the watchdog and the crashed units
/// ([`SupervisorState::tick`]), and after a revert, the binaries and the
/// pointer of the generation it went back to.  A tick that fails after its
/// revert still puts them back.
pub fn maintenance<B: ProcessLauncher, S: ResidentSystem>(
    state: &mut SupervisorState<B>,
    system: &mut S,
    now: u64,
) -> Result<TickOutcome, SupervisorError> {
    let expiring = state
        .pending_test()
        .filter(|pending| now >= pending.deadline)
        .map(|pending| (pending.target.clone(), pending.previous.clone()));
    let outcome = state.tick(now);
    if let Some((target, previous)) = expiring
        && state.pending_test().is_none()
        && state.current_generation() == Some(previous.as_str())
    {
        system.bind_generation(Some(&target), &previous)?;
        system.set_current(&previous)?;
    }
    outcome
}

fn read_commands<R: Read>(reader: R, commands: mpsc::Sender<String>) {
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let text = line.trim_end_matches(['\r', '\n']).to_owned();
                if !text.is_empty() && commands.send(text).is_err() {
                    break;
                }
            }
            // A note that lands mid-read ends it; the read goes on.
            Err(ref error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Serves `commands` on the resident's thread: a line answered with a line,
/// and a tick wherever a second passes without one.  A hangup (every client
/// end gone) ends the reading, not the resident: its units keep their
/// maintenance.  `QUIT` ends it.
pub fn run_supervisor_event_loop<B, S, R, W>(
    mut state: SupervisorState<B>,
    mut system: S,
    commands: R,
    mut replies: W,
) -> Result<(), String>
where
    B: ProcessLauncher,
    S: ResidentSystem,
    R: Read + Send + 'static,
    W: Write,
{
    let (sender, receiver) = mpsc::channel::<String>();
    thread::spawn(move || read_commands(commands, sender));
    let started = Instant::now();
    let now = || started.elapsed().as_secs();
    loop {
        match receiver.recv_timeout(SUPERVISOR_TICK) {
            Ok(line) => {
                let quitting = line.split_whitespace().next() == Some("QUIT");
                let reply = handle_ctl_command(&mut state, &mut system, &line, now());
                // A client that hung up before its answer took the answer's way with it.
                if writeln!(replies, "{reply}").and_then(|()| replies.flush()).is_err() {
                    eprintln!("r9-sup: '{line}': the reply could not be written");
                }
                if quitting {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Err(error) = maintenance(&mut state, &mut system, now()) {
                    eprintln!("r9-sup: {error}");
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                thread::sleep(SUPERVISOR_TICK);
                if let Err(error) = maintenance(&mut state, &mut system, now()) {
                    eprintln!("r9-sup: {error}");
                }
            }
        }
    }
}

/// One command to the resident over `commands`, its reply from `replies`:
/// the answer without `OK `, or the refusal without `ERR `.
pub fn rpc_over<C: Write, R: BufRead>(
    command: &str,
    commands: &mut C,
    replies: &mut R,
) -> Result<String, String> {
    writeln!(commands, "{command}").map_err(|error| format!("write ctl: {error}"))?;
    commands.flush().map_err(|error| format!("flush ctl: {error}"))?;
    let mut reply = String::new();
    replies.read_line(&mut reply).map_err(|error| format!("read ctl reply: {error}"))?;
    let reply = reply.trim_end_matches(['\r', '\n']);
    match reply.strip_prefix("ERR ") {
        Some(refusal) => Err(refusal.to_owned()),
        None => match reply.strip_prefix("OK ") {
            Some(answer) => Ok(answer.to_owned()),
            None if reply.is_empty() => Err("the supervisor hung up".to_owned()),
            None => Err(format!("not a supervisor reply: '{reply}'")),
        },
    }
}

/// How a command reaches the resident supervisor.
pub trait SupervisorLink {
    /// Whether `/srv/r9-sup.ctl` is posted.
    fn posted(&self) -> bool;
    /// One control line and its reply: the answer, or the refusal.
    fn rpc(&self, command: &str) -> Result<String, String>;
}

/// The resident at `/srv/r9-sup.ctl`.
pub struct Posted;

impl SupervisorLink for Posted {
    fn posted(&self) -> bool {
        supervisor_posted()
    }

    fn rpc(&self, command: &str) -> Result<String, String> {
        send_supervisor_rpc(command)
    }
}

/// One command to the resident at `/srv/r9-sup.ctl`, and its reply.
pub fn send_supervisor_rpc(command: &str) -> Result<String, String> {
    let end = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(SUPERVISOR_SRV_PATH)
        .map_err(|error| format!("open {SUPERVISOR_SRV_PATH}: {error} (is r9-sup running?)"))?;
    let mut commands = end.try_clone().map_err(|error| format!("dup ctl: {error}"))?;
    let mut replies = BufReader::new(end);
    rpc_over(command, &mut commands, &mut replies)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon(id: &str, hash: &str) -> UnitSpec {
        UnitSpec {
            id: id.to_owned(),
            kind: UnitKind::Daemon,
            unit_hash: hash.to_owned(),
            bin: format!("/bin/{id}"),
            args: Vec::new(),
        }
    }

    #[test]
    fn session_desktop_changes_are_pending_never_process_actions() {
        let active = [daemon("venti", "v1"), daemon("discover", "d1"), daemon("rio", "r1")];
        let desired = [daemon("venti", "v1"), daemon("discover", "d1"), daemon("rio", "r2")];
        let plan = compute_reconcile_plan(&active, &desired).unwrap();
        assert_eq!(plan.kept, vec!["discover", "venti"]);
        assert!(plan.stopped.is_empty() && plan.started.is_empty() && plan.reloaded.is_empty());
        assert_eq!(
            plan.session_pending,
            vec![SessionPending { id: "rio".to_owned(), change: SessionChange::Changed }]
        );
        let added = compute_reconcile_plan(&active[..2], &desired).unwrap();
        assert!(added.started.is_empty());
        assert_eq!(added.session_pending[0].change, SessionChange::Added);
        let removed = compute_reconcile_plan(&active, &desired[..2]).unwrap();
        assert!(removed.stopped.is_empty());
        assert_eq!(removed.session_pending[0].change, SessionChange::Removed);
    }

    #[test]
    fn seeded_apply_keeps_unchanged_units_and_tick_never_respawns_rio() {
        let gen1 = [daemon("venti", "v1"), daemon("discover", "d1"), daemon("rio", "r1")];
        let mut state = SupervisorState::seeded(MockProcessLauncher::new(), "gen-0001", &gen1);
        let gen2 = [daemon("venti", "v1"), daemon("discover", "d1"), daemon("rio", "r2")];
        let report = state.switch("gen-0002", &gen2).unwrap();
        assert_eq!(report.session_pending.len(), 1);
        assert!(state.backend().start_order().is_empty());
        assert!(state.backend().stop_order().is_empty());
        assert!(state.backend().reload_order().is_empty());
        assert_eq!(state.session_pending_generation(), Some("gen-0002"));

        state.backend_mut().crash("rio");
        assert!(state.tick(1).unwrap().restarted.is_empty());
        assert!(state.backend().start_order().is_empty());
    }

    #[test]
    fn desired_and_acknowledged_diverge_on_failure() {
        let mut state =
            SupervisorState::seeded(MockProcessLauncher::new(), "gen-0001", &[daemon("rio", "r1")]);
        state.backend_mut().fail_next_start("discover");
        let gen2 = [daemon("rio", "r2"), daemon("discover", "d1")];
        assert!(state.switch("gen-0002", &gen2).is_err());
        let status = state.status(0);
        assert_eq!(status.desired.as_deref(), Some("gen-0002"));
        assert_eq!(status.current.as_deref(), Some("gen-0001"));
        assert!(status.session_pending.is_none());
        assert!(!state.backend().start_order().contains(&"rio".to_owned()));
    }

    #[test]
    fn host_launcher_never_spawns_or_reloads_rio() {
        let mut launcher = HostProcessLauncher::new(std::env::temp_dir());
        assert!(launcher.start(&daemon("rio", "r1")).is_err());
        assert!(launcher.reload(&daemon("rio", "r1")).is_err());
    }

    #[test]
    fn ensure_log_file_creates_an_absent_log_and_keeps_an_existing_one() {
        let path = std::env::temp_dir().join(format!("r9-sup-log-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        ensure_log_file(&path).unwrap();
        assert!(path.is_file());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        std::fs::write(&path, b"kept\n").unwrap();
        ensure_log_file(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"kept\n");
        let _ = std::fs::remove_file(&path);
    }
}
