#![forbid(unsafe_code)]

//! Pure supervisor reconciliation and watchdog state machines.
//!
//! This module never spawns a process, opens `/srv`, or reads `/proc`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::generation::{UnitKind, UnitSpec};

/// Host-model watchdog ceiling, matching the documented one-hour clamp.
pub const MAX_WATCHDOG_SECS: u64 = 3600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SupervisorError {
    DuplicateUnitId { side: &'static str, id: String },
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateUnitId { side, id } => {
                write!(f, "{side} unit list contains duplicate id '{id}'")
            }
        }
    }
}

impl std::error::Error for SupervisorError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcilePlan {
    pub kept: Vec<String>,
    pub stopped: Vec<String>,
    pub started: Vec<UnitSpec>,
}

/// Computes the minimal transition between two unit manifests.
///
/// Unchanged `(id, unit_hash)` pairs are untouched.  Beacons stop before
/// daemons, daemons start before beacons, and each class is ordered by unit
/// ID.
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
    for old in active {
        match desired_map.get(old.id.as_str()) {
            Some(new) if new.unit_hash == old.unit_hash => kept.push(old.id.clone()),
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
        if !unchanged {
            match new.kind {
                UnitKind::Daemon => start_daemons.push(new.clone()),
                UnitKind::Beacon => start_beacons.push(new.clone()),
            }
        }
    }

    kept.sort();
    stop_beacons.sort();
    stop_daemons.sort();
    start_daemons.sort_by(|left, right| left.id.cmp(&right.id));
    start_beacons.sort_by(|left, right| left.id.cmp(&right.id));

    let mut stopped = stop_beacons;
    stopped.extend(stop_daemons);
    let mut started = start_daemons;
    started.extend(start_beacons);
    Ok(ReconcilePlan { kept, stopped, started })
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
