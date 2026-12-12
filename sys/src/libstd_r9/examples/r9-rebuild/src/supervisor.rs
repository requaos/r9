#![forbid(unsafe_code)]

//! Supervisor reconciliation and watchdog state machines.
//!
//! The planner is pure.  [`HostProcessLauncher`] is the one live adapter: it
//! validates the 96-byte argv ceiling and spawns through `std::process`; host
//! tests use [`MockProcessLauncher`] instead.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::generation::{MAX_SAFE_ARGV_LEN, UnitKind, UnitSpec};

/// Watchdog ceiling, matching the documented one-hour clamp.
pub const MAX_WATCHDOG_SECS: u64 = 3600;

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
        }
    }
}

impl std::error::Error for SupervisorError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcilePlan {
    pub kept: Vec<String>,
    pub stopped: Vec<String>,
    pub reloaded: Vec<UnitSpec>,
    pub started: Vec<UnitSpec>,
}

/// Units whose open FIDs and `/srv` descriptors must survive a config change.
pub fn is_stateful_unit(id: &str) -> bool {
    id == "venti" || id.starts_with("fossil") || id.starts_with("exportfs")
}

/// Computes the minimal transition between two unit manifests.
///
/// Unchanged `(id, unit_hash)` pairs are untouched.  A modified stateful
/// `venti`/`fossil`/`exportfs` unit is reloaded in place, never stopped.  All
/// other changed units restart.  Beacons stop before daemons, daemons start
/// before beacons, and each class is ordered by unit ID.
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
    for old in active {
        match desired_map.get(old.id.as_str()) {
            Some(new) if new.unit_hash == old.unit_hash => kept.push(old.id.clone()),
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

    let mut stopped = stop_beacons;
    stopped.extend(stop_daemons);
    let mut started = start_daemons;
    started.extend(start_beacons);
    Ok(ReconcilePlan { kept, stopped, reloaded, started })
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusReport {
    pub current: Option<String>,
    pub previous: Option<String>,
    pub active_units: Vec<String>,
    pub pending: Option<PendingStatus>,
}

impl fmt::Display for StatusReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let current = self.current.as_deref().unwrap_or("-");
        let previous = self.previous.as_deref().unwrap_or("-");
        let state = match &self.pending {
            Some(pending) => format!(
                "testing(revert_to={},deadline={},remaining={})",
                pending.previous, pending.deadline, pending.remaining_secs
            ),
            None => "stable".to_owned(),
        };
        write!(
            f,
            "gen={current} previous={previous} state={state} units={}",
            self.active_units.join(",")
        )
    }
}

pub struct SupervisorState<B: ProcessLauncher> {
    backend: B,
    active: BTreeMap<String, UnitSpec>,
    current: Option<String>,
    previous: Option<String>,
    pending_test: Option<PendingTest>,
}

impl<B: ProcessLauncher> SupervisorState<B> {
    pub fn new(backend: B) -> Self {
        Self { backend, active: BTreeMap::new(), current: None, previous: None, pending_test: None }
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
        let report = self.apply(target, desired)?;
        self.previous = self.current.clone();
        self.current = Some(target.to_owned());
        Ok(report)
    }

    pub fn tick(&mut self, now: u64) -> Result<TickOutcome, SupervisorError> {
        let mut rolled_back = None;
        if let Some(pending) = self.pending_test.clone()
            && now >= pending.deadline
        {
            self.apply(&pending.previous, &pending.previous_units)?;
            self.previous = self.current.clone();
            self.current = Some(pending.previous.clone());
            self.pending_test = None;
            rolled_back = Some((pending.target, pending.previous));
        }

        let mut restarted = Vec::new();
        let active: Vec<UnitSpec> = self.active.values().cloned().collect();
        for spec in active {
            match self.backend.status(&spec.id) {
                Ok(ProcessStatus::Crashed) => {
                    self.backend.restart(&spec).map_err(|error| {
                        SupervisorError::RestartFailed {
                            id: spec.id.clone(),
                            message: error.to_string(),
                        }
                    })?;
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
            previous: self.previous.clone(),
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
        Ok(ReconcileReport {
            gen_id: gen_id.to_owned(),
            kept: plan.kept,
            stopped: plan.stopped,
            reloaded: plan.reloaded.iter().map(|unit| unit.id.clone()).collect(),
            started: plan.started.iter().map(|unit| unit.id.clone()).collect(),
        })
    }

    fn apply_plan(&mut self, plan: &ReconcilePlan) -> Result<(), SupervisorError> {
        for id in &plan.stopped {
            self.backend.stop(id)?;
        }
        for unit in &plan.reloaded {
            self.backend.reload(unit)?;
        }
        for unit in &plan.started {
            self.backend.start(unit)?;
        }
        Ok(())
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
        for unit in old_active.values() {
            let running = self.backend.status(&unit.id).ok() == Some(ProcessStatus::Running);
            if !running && let Err(error) = self.backend.start(unit) {
                errors.push(error.to_string());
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

impl ProcessLauncher for HostProcessLauncher {
    fn start(&mut self, spec: &UnitSpec) -> Result<(), SupervisorError> {
        validate_argv_bound(spec)?;
        if self.children.contains_key(&spec.id) {
            return Ok(());
        }
        let log_path = self.log_dir.join(format!("{}.log", spec.id));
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
        let result = child.kill().and_then(|()| child.wait().map(|_| ()));
        result.map_err(|e| SupervisorError::StopFailed { id: id.to_owned(), message: e.to_string() })
    }

    fn reload(&mut self, _spec: &UnitSpec) -> Result<(), SupervisorError> {
        // No portable reload signal without libc: a reload is a clean restart.
        self.stop(&_spec.id)?;
        self.start(_spec)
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
