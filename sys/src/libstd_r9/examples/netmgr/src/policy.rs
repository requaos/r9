//! Pure, host-testable sticky Wi-Fi policy.
//!
//! The policy observes adapter snapshots (association state, cached scan
//! results, saved factotum SSIDs, DHCP status) and deterministic clock ticks.
//! It emits mutations for a serialized controller to execute:
//! scans, association connects (the controller retrieves the secret just in
//! time), disconnects and per-association IP configuration generations.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::backend::DhcpStatus;
use crate::model::Adapter;
use crate::wire::{ScanEntry, WifiSecurity, WifiState};

/// Time between requesting a scan and trusting cached `wifiscan` for
/// selection.  Routine status polls never trigger scans.
pub const SCAN_SETTLE_MS: u64 = 1_000;
pub const SCAN_BACKOFF_INITIAL_MS: u64 = 1_000;
pub const SCAN_BACKOFF_MAX_MS: u64 = 30_000;
pub const CONNECT_BACKOFF_INITIAL_MS: u64 = 1_000;
pub const CONNECT_BACKOFF_MAX_MS: u64 = 10_000;
pub const CONNECT_TIMEOUT_MS: u64 = 15_000;
pub const MAX_CONNECT_ATTEMPTS: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyTarget {
    pub adapter: String,
    pub essid: String,
    pub security: WifiSecurity,
    pub manual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManualCommand {
    Connect { adapter: String, essid: String, security: WifiSecurity },
    Disconnect { adapter: String },
    Forget { essid: String },
    Reconnect { adapter: Option<String> },
    Refresh { adapter: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    TriggerScan { adapter: String },
    Connect { adapter: String, essid: String, security: WifiSecurity },
    Disconnect { adapter: String },
    Forget { essid: String },
    StartIpConfig { adapter: String, generation: u64 },
}

pub struct PolicyInput<'a> {
    pub adapters: &'a [Adapter],
    pub adapter_error: Option<&'a str>,
    pub scans: &'a BTreeMap<String, Result<Vec<ScanEntry>, String>>,
    pub saved: &'a Result<Vec<String>, String>,
    pub now_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyStatus {
    pub adapter: Option<String>,
    pub phase: String,
    pub suppressed: bool,
    pub desired: Option<String>,
    pub desired_manual: bool,
    pub associated: bool,
    pub essid: Option<String>,
    pub bssid: Option<String>,
    pub link_generation: Option<u64>,
    pub ip_generation: Option<u64>,
    pub dhcp_state: Option<String>,
    pub dhcp_ip: Option<String>,
    pub dhcp_bound: bool,
    pub dhcp_error: Option<String>,
    pub last_error: Option<String>,
    pub scan_backoff_ms: u64,
    pub connect_attempts: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Association {
    essid: String,
    bssid: Option<String>,
    security: WifiSecurity,
    link_generation: Option<u64>,
}

impl Association {
    fn same_link(&self, other: &Association) -> bool {
        self.essid == other.essid
            && self.bssid == other.bssid
            && self.link_generation == other.link_generation
    }
}

#[derive(Clone, Debug)]
struct PendingConnect {
    target: PolicyTarget,
    attempts: u32,
    last_attempt_ms: u64,
    deadline_ms: u64,
    next_retry_ms: Option<u64>,
    write_ok: bool,
}

struct AdapterState {
    present: bool,
    wireless: bool,
    last_adapter: Option<Adapter>,
    association: Option<Association>,
    desired: Option<PolicyTarget>,
    pending: Option<PendingConnect>,
    suppressed: bool,
    initial_scan_done: bool,
    scan_settle_until_ms: Option<u64>,
    scan_ready_for_selection: bool,
    next_scan_ms: Option<u64>,
    scan_backoff_ms: u64,
    last_scan_error: Option<String>,
    ip_generation_counter: u64,
    last_dhcp_generation: Option<u64>,
    last_dhcp: Option<DhcpStatus>,
    last_error: Option<String>,
    connect_attempts: u32,
    last_ready: bool,
}

impl AdapterState {
    fn new() -> Self {
        Self {
            present: false,
            wireless: false,
            last_adapter: None,
            association: None,
            desired: None,
            pending: None,
            suppressed: false,
            initial_scan_done: false,
            scan_settle_until_ms: None,
            scan_ready_for_selection: false,
            next_scan_ms: None,
            scan_backoff_ms: SCAN_BACKOFF_INITIAL_MS,
            last_scan_error: None,
            ip_generation_counter: 0,
            last_dhcp_generation: None,
            last_dhcp: None,
            last_error: None,
            connect_attempts: 0,
            last_ready: false,
        }
    }
}

pub struct StickyWifiPolicy {
    states: BTreeMap<String, AdapterState>,
    forgotten: BTreeSet<String>,
    pending_refresh_all: bool,
    pending_reconnect_all: bool,
    global_error: Option<String>,
    last_backend_error: Option<String>,
}

impl Default for StickyWifiPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl StickyWifiPolicy {
    pub fn new() -> Self {
        Self {
            states: BTreeMap::new(),
            forgotten: BTreeSet::new(),
            pending_refresh_all: false,
            pending_reconnect_all: false,
            global_error: None,
            last_backend_error: None,
        }
    }

    pub fn state_exists(&self, adapter: &str) -> bool {
        self.states.contains_key(adapter)
    }

    pub fn report(&self) -> Option<PolicyStatus> {
        let state = self
            .states
            .iter()
            .find(|(_, state)| {
                state.wireless || state.last_adapter.as_ref().is_some_and(Adapter::is_wireless)
            })
            .or_else(|| self.states.iter().next())?;
        Some(self.build_report(state.0, state.1))
    }

    pub fn report_for(&self, adapter: &str) -> Option<PolicyStatus> {
        let state = self.states.get(adapter)?;
        Some(self.build_report(adapter, state))
    }

    pub fn reports(&self) -> Vec<PolicyStatus> {
        self.states
            .iter()
            .filter(|(_, state)| {
                state.wireless || state.last_adapter.as_ref().is_some_and(Adapter::is_wireless)
            })
            .map(|(name, state)| self.build_report(name, state))
            .collect()
    }

    fn build_report(&self, adapter: &str, state: &AdapterState) -> PolicyStatus {
        let association = state.association.as_ref();
        let dhcp = state.last_dhcp.as_ref();
        let stale_link = match (association, dhcp.and_then(|s| s.link_gen)) {
            (Some(assoc), Some(dhcp_gen)) => {
                assoc.link_generation.is_some_and(|link_gen| link_gen != dhcp_gen)
            }
            _ => false,
        };
        let mut dhcp_error = dhcp.and_then(|s| s.error.clone());
        if dhcp_error.is_none() && dhcp.is_some_and(|s| s.is_error()) {
            dhcp_error = Some("ipconfig reported an error state".to_string());
        }
        if dhcp_error.is_none() && stale_link {
            let link = association.and_then(|a| a.link_generation).unwrap_or(0);
            let dhcp_gen = dhcp.and_then(|s| s.link_gen).unwrap_or(0);
            dhcp_error = Some(format!(
                "stale ipconfig link_gen {dhcp_gen} for association link_gen {link}"
            ));
        }
        let dhcp_bound =
            association.is_some() && !stale_link && dhcp.is_some_and(DhcpStatus::is_bound);
        let phase = if state.suppressed {
            "suppressed"
        } else if association.is_some() {
            if dhcp_bound { "dhcp-bound" } else { "associated" }
        } else if state.pending.is_some() {
            "connecting"
        } else if !state.last_ready {
            "waiting-for-credentials"
        } else if state.scan_settle_until_ms.is_some() {
            "scanning"
        } else {
            "disconnected"
        };
        let last_error = state
            .last_error
            .clone()
            .or_else(|| self.global_error.clone())
            .or_else(|| self.last_backend_error.clone())
            .or_else(|| dhcp_error.clone());
        PolicyStatus {
            adapter: Some(adapter.to_string()),
            phase: phase.to_string(),
            suppressed: state.suppressed,
            desired: state.desired.as_ref().map(|t| t.essid.clone()),
            desired_manual: state.desired.as_ref().is_some_and(|t| t.manual),
            associated: association.is_some(),
            essid: association.map(|a| a.essid.clone()),
            bssid: association.and_then(|a| a.bssid.clone()),
            link_generation: association.and_then(|a| a.link_generation),
            ip_generation: state.last_dhcp_generation,
            dhcp_state: dhcp.map(|s| {
                if s.state.is_empty() { "unknown".to_string() } else { s.state.clone() }
            }),
            dhcp_ip: if dhcp_bound { dhcp.and_then(|s| s.ip.clone()) } else { None },
            dhcp_bound,
            dhcp_error,
            last_error,
            scan_backoff_ms: state.scan_backoff_ms,
            connect_attempts: state.connect_attempts.max(
                state.pending.as_ref().map(|p| p.attempts).unwrap_or(0),
            ),
        }
    }

    pub fn command(&mut self, command: ManualCommand, now_ms: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        match command {
            ManualCommand::Connect { adapter, essid, security } => {
                let state = self.states.entry(adapter.clone()).or_insert_with(AdapterState::new);
                state.wireless = true;
                state.suppressed = false;
                state.last_error = None;
                state.scan_settle_until_ms = None;
                state.scan_ready_for_selection = false;
                state.next_scan_ms = None;
                let target = PolicyTarget {
                    adapter: adapter.clone(),
                    essid: essid.clone(),
                    security,
                    manual: true,
                };
                state.desired = Some(target.clone());
                state.pending = Some(PendingConnect {
                    target,
                    attempts: 1,
                    last_attempt_ms: now_ms,
                    deadline_ms: now_ms.saturating_add(CONNECT_TIMEOUT_MS),
                    next_retry_ms: None,
                    write_ok: false,
                });
                state.connect_attempts = 1;
                actions.push(Action::Connect { adapter, essid, security });
            }
            ManualCommand::Disconnect { adapter } => {
                let state = self.states.entry(adapter.clone()).or_insert_with(AdapterState::new);
                state.wireless = true;
                state.suppressed = true;
                state.desired = None;
                state.pending = None;
                state.scan_settle_until_ms = None;
                state.scan_ready_for_selection = false;
                state.next_scan_ms = None;
                state.last_error = None;
                actions.push(Action::Disconnect { adapter });
            }
            ManualCommand::Forget { essid } => {
                self.forgotten.insert(essid.clone());
                for state in self.states.values_mut() {
                    if state.desired.as_ref().is_some_and(|t| t.essid == essid) {
                        state.desired = None;
                    }
                    if state.pending.as_ref().is_some_and(|p| p.target.essid == essid) {
                        state.pending = None;
                    }
                }
                actions.push(Action::Forget { essid });
            }
            ManualCommand::Refresh { adapter } => {
                self.queue_scan_command(adapter, now_ms, false, &mut actions);
            }
            ManualCommand::Reconnect { adapter } => {
                self.queue_scan_command(adapter, now_ms, true, &mut actions);
            }
        }
        actions
    }

    fn queue_scan_command(
        &mut self,
        adapter: Option<String>,
        now_ms: u64,
        reconnect: bool,
        actions: &mut Vec<Action>,
    ) {
        let names: Vec<String> = match adapter {
            Some(name) => {
                let state = self.states.entry(name.clone()).or_insert_with(AdapterState::new);
                state.wireless = true;
                vec![name]
            }
            None => self
                .states
                .iter()
                .filter(|(_, state)| {
                    state.wireless || state.last_adapter.as_ref().is_some_and(Adapter::is_wireless)
                })
                .map(|(name, _)| name.clone())
                .collect(),
        };
        if names.is_empty() {
            if reconnect {
                self.pending_reconnect_all = true;
            } else {
                self.pending_refresh_all = true;
            }
            return;
        }
        for name in names {
            let Some(state) = self.states.get_mut(&name) else { continue };
            if reconnect {
                state.suppressed = false;
                state.desired = None;
                state.pending = None;
                state.last_error = None;
            }
            if state.association.is_some() {
                state.scan_ready_for_selection = false;
                actions.push(Action::TriggerScan { adapter: name });
            } else {
                state.scan_backoff_ms = SCAN_BACKOFF_INITIAL_MS;
                state.initial_scan_done = true;
                trigger_scan_action(state, &name, now_ms, actions);
            }
        }
    }

    pub fn tick(&mut self, input: &PolicyInput<'_>) -> Vec<Action> {
        let mut actions = Vec::new();
        let now = input.now_ms;

        let mut known_saved = BTreeSet::new();
        let mut saved_error = None;
        match input.saved {
            Ok(list) => {
                self.forgotten.retain(|essid| list.iter().any(|saved| saved == essid));
                for essid in list {
                    if !self.forgotten.contains(essid) {
                        known_saved.insert(essid.clone());
                    }
                }
            }
            Err(error) => saved_error = Some(error.clone()),
        }
        let ready = !known_saved.is_empty();

        self.last_backend_error = input
            .adapter_error
            .map(|error| format!("adapters: {error}"))
            .or_else(|| saved_error.map(|error| format!("factotum: {error}")));
        if input.adapter_error.is_some() {
            return actions;
        }

        let mut wireless: Vec<Adapter> =
            input.adapters.iter().filter(|adapter| adapter.is_wireless()).cloned().collect();
        wireless.sort_by(|a, b| a.name.cmp(&b.name));
        let seen_names: BTreeSet<String> =
            wireless.iter().map(|adapter| adapter.name.clone()).collect();

        let mut refresh_all = std::mem::take(&mut self.pending_refresh_all);
        let mut reconnect_all = std::mem::take(&mut self.pending_reconnect_all);
        if wireless.is_empty() {
            self.pending_refresh_all = refresh_all;
            self.pending_reconnect_all = reconnect_all;
            refresh_all = false;
            reconnect_all = false;
            for state in self.states.values_mut() {
                state.present = false;
            }
        }

        let mut new_association_seen = false;
        for adapter in wireless {
            let name = adapter.name.clone();
            let state = self.states.entry(name.clone()).or_insert_with(AdapterState::new);
            let reappeared = state.last_adapter.is_some() && !state.present;
            state.present = true;
            state.wireless = true;
            state.last_adapter = Some(adapter.clone());
            state.last_ready = ready;
            state.last_dhcp = adapter.dhcp.clone();
            if reappeared {
                state.association = None;
                state.initial_scan_done = false;
                state.pending = None;
                state.desired = None;
                state.scan_settle_until_ms = None;
                state.scan_ready_for_selection = false;
                state.next_scan_ms = None;
            }

            let current_assoc = association_from_adapter(&adapter);
            let confirmed_down = is_confirmed_disconnected(&adapter);
            let mut triggered = false;

            if let Some(assoc) = current_assoc {
                let is_new = state
                    .association
                    .as_ref()
                    .map(|old| !old.same_link(&assoc))
                    .unwrap_or(true);
                if is_new {
                    let same_target = state
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.target.essid == assoc.essid);
                    state.association = Some(assoc.clone());
                    state.ip_generation_counter = state.ip_generation_counter.saturating_add(1);
                    let generation = state.ip_generation_counter;
                    state.last_dhcp_generation = Some(generation);
                    state.last_error = None;
                    state.scan_settle_until_ms = None;
                    state.scan_ready_for_selection = false;
                    state.next_scan_ms = None;
                    state.scan_backoff_ms = SCAN_BACKOFF_INITIAL_MS;
                    state.connect_attempts = 0;
                    new_association_seen = true;
                    if same_target {
                        let manual = state
                            .pending
                            .as_ref()
                            .map(|p| p.target.manual)
                            .unwrap_or(false);
                        let target = state.pending.take().map(|p| p.target);
                        if manual {
                            state.desired = target;
                        } else if state.desired.is_none() {
                            state.desired = target;
                        }
                    }
                    if let Some(desired) = &state.desired
                        && desired.essid != assoc.essid
                    {
                        state.desired = None;
                    }
                    actions.push(Action::StartIpConfig {
                        adapter: name.clone(),
                        generation,
                    });
                } else if let Some(pending) = &state.pending
                    && pending.target.essid == assoc.essid
                    && pending.write_ok
                {
                    if pending.target.manual {
                        state.desired = Some(pending.target.clone());
                    }
                    state.pending = None;
                }
                state.scan_ready_for_selection = false;
            } else if state.pending.is_some() {
                if state.association.take().is_some() {
                    // Explicit/automatic switch in progress: invalidate the old
                    // association without treating it as an unexpected loss.
                    if state.desired.as_ref().is_some_and(|target| !target.manual) {
                        state.desired = None;
                    }
                    state.scan_settle_until_ms = None;
                    state.scan_ready_for_selection = false;
                }
            } else if confirmed_down {
                if let Some(_old) = state.association.take() {
                    state.desired = None;
                    state.scan_settle_until_ms = None;
                    state.scan_ready_for_selection = false;
                    state.last_dhcp_generation = None;
                    if !state.suppressed {
                        state.initial_scan_done = true;
                        state.scan_backoff_ms = SCAN_BACKOFF_INITIAL_MS;
                        trigger_scan_action(state, &name, now, &mut actions);
                        triggered = true;
                    } else {
                        state.next_scan_ms = None;
                    }
                }
            }

            if state.association.is_none() && state.pending.is_some() {
                let timed_out = state
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.next_retry_ms.is_none() && now >= p.deadline_ms);
                if timed_out {
                    fail_pending_connect(
                        state,
                        "timed out waiting for association".to_string(),
                        now,
                    );
                }
                let retry = state.pending.as_ref().and_then(|p| p.next_retry_ms);
                if let Some(retry_at) = retry
                    && now >= retry_at
                    && let Some(pending) = state.pending.as_mut()
                {
                    pending.attempts = pending.attempts.saturating_add(1);
                    pending.last_attempt_ms = now;
                    pending.deadline_ms = now.saturating_add(CONNECT_TIMEOUT_MS);
                    pending.next_retry_ms = None;
                    pending.write_ok = false;
                    state.connect_attempts = pending.attempts;
                    actions.push(Action::Connect {
                        adapter: name.clone(),
                        essid: pending.target.essid.clone(),
                        security: pending.target.security,
                    });
                }
            }

            if !ready {
                state.initial_scan_done = false;
                state.scan_settle_until_ms = None;
                state.scan_ready_for_selection = false;
                state.next_scan_ms = None;
                state.scan_backoff_ms = SCAN_BACKOFF_INITIAL_MS;
            }

            if reconnect_all || refresh_all {
                if reconnect_all {
                    state.suppressed = false;
                    state.desired = None;
                    state.pending = None;
                    state.last_error = None;
                }
                if state.association.is_some() {
                    state.scan_ready_for_selection = false;
                    actions.push(Action::TriggerScan { adapter: name.clone() });
                } else {
                    state.scan_backoff_ms = SCAN_BACKOFF_INITIAL_MS;
                    state.initial_scan_done = true;
                    trigger_scan_action(state, &name, now, &mut actions);
                }
                triggered = true;
            }

            if !state.suppressed
                && ready
                && !state.initial_scan_done
                && state.pending.is_none()
                && !triggered
            {
                state.initial_scan_done = true;
                state.scan_backoff_ms = SCAN_BACKOFF_INITIAL_MS;
                trigger_scan_action(state, &name, now, &mut actions);
                triggered = true;
            }

            if !state.suppressed
                && ready
                && state.association.is_none()
                && state.pending.is_none()
                && !triggered
            {
                if let Some(until) = state.scan_settle_until_ms {
                    if now >= until {
                        state.scan_settle_until_ms = None;
                        state.scan_ready_for_selection = true;
                    }
                }
                if state.scan_ready_for_selection && state.scan_settle_until_ms.is_none() {
                    state.scan_ready_for_selection = false;
                    match input.scans.get(&name) {
                        Some(Ok(entries)) => {
                            state.last_scan_error = None;
                            if let Some(entry) = select_known_network(entries, &known_saved) {
                                let target = PolicyTarget {
                                    adapter: name.clone(),
                                    essid: entry.essid.clone(),
                                    security: entry.security,
                                    manual: false,
                                };
                                state.desired = Some(target.clone());
                                state.pending = Some(PendingConnect {
                                    target,
                                    attempts: 1,
                                    last_attempt_ms: now,
                                    deadline_ms: now.saturating_add(CONNECT_TIMEOUT_MS),
                                    next_retry_ms: None,
                                    write_ok: false,
                                });
                                state.connect_attempts = 1;
                                state.last_error = None;
                                actions.push(Action::Connect {
                                    adapter: name.clone(),
                                    essid: entry.essid,
                                    security: entry.security,
                                });
                            }
                        }
                        Some(Err(error)) => {
                            if state.last_scan_error.as_deref() != Some(error.as_str()) {
                                state.last_error = Some(format!("scan {name}: {error}"));
                            }
                            state.last_scan_error = Some(error.clone());
                        }
                        None => {}
                    }
                }
                if state.pending.is_none()
                    && state.scan_settle_until_ms.is_none()
                    && state.next_scan_ms.is_some_and(|due| now >= due)
                {
                    trigger_scan_action(state, &name, now, &mut actions);
                }
            }
        }
        for (name, state) in self.states.iter_mut() {
            if !seen_names.contains(name.as_str()) {
                state.present = false;
            }
        }
        if new_association_seen {
            self.global_error = None;
        }

        actions
    }

    pub fn note_connect_result(
        &mut self,
        adapter: &str,
        essid: &str,
        result: Result<(), String>,
        now_ms: u64,
    ) {
        let Some(state) = self.states.get_mut(adapter) else { return };
        let matches = state.pending.as_ref().is_some_and(|pending| pending.target.essid == essid);
        if !matches {
            if let Err(error) = result {
                state.last_error = Some(format!("connect to {essid} failed: {error}"));
            }
            return;
        }
        match result {
            Ok(()) => {
                if let Some(pending) = state.pending.as_mut() {
                    pending.write_ok = true;
                }
                state.last_error = None;
            }
            Err(error) => fail_pending_connect(state, error, now_ms),
        }
    }

    pub fn note_scan_failed(&mut self, adapter: &str, error: &str, now_ms: u64) {
        let Some(state) = self.states.get_mut(adapter) else { return };
        state.last_error = Some(format!("scan {adapter} failed: {error}"));
        state.scan_settle_until_ms = None;
        state.scan_ready_for_selection = false;
        if !state.suppressed
            && state.association.is_none()
            && state.next_scan_ms.is_none()
        {
            state.next_scan_ms = Some(now_ms.saturating_add(state.scan_backoff_ms));
        }
    }

    pub fn note_disconnect_result(&mut self, adapter: &str, result: Result<(), String>) {
        if let Err(error) = result
            && let Some(state) = self.states.get_mut(adapter)
        {
            state.last_error = Some(format!("disconnect {adapter} failed: {error}"));
        }
    }

    pub fn note_forget_result(&mut self, essid: &str, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.global_error = None;
            }
            Err(error) => {
                self.forgotten.remove(essid);
                let message = format!("forget {essid} failed: {error}");
                if self.states.is_empty() {
                    self.global_error = Some(message);
                } else {
                    for state in self.states.values_mut() {
                        state.last_error = Some(message.clone());
                    }
                }
            }
        }
    }

    pub fn note_ip_config_result(
        &mut self,
        adapter: &str,
        generation: u64,
        result: Result<(), String>,
    ) {
        let Some(state) = self.states.get_mut(adapter) else { return };
        if let Err(error) = result {
            state.last_error = Some(format!("ipconfig generation {generation} failed: {error}"));
            if state.last_dhcp_generation == Some(generation) {
                let mut dhcp = state.last_dhcp.clone().unwrap_or_default();
                dhcp.state = "error".to_string();
                dhcp.error = Some(error);
                state.last_dhcp = Some(dhcp);
            }
        }
    }
}

fn trigger_scan_action(
    state: &mut AdapterState,
    adapter: &str,
    now_ms: u64,
    actions: &mut Vec<Action>,
) {
    actions.push(Action::TriggerScan { adapter: adapter.to_string() });
    state.scan_settle_until_ms = Some(now_ms.saturating_add(SCAN_SETTLE_MS));
    state.scan_ready_for_selection = false;
    if state.association.is_none() {
        let delay = if state.scan_backoff_ms == 0 {
            SCAN_BACKOFF_INITIAL_MS
        } else {
            state.scan_backoff_ms
        };
        state.next_scan_ms = Some(now_ms.saturating_add(delay));
        state.scan_backoff_ms = delay.saturating_mul(2).min(SCAN_BACKOFF_MAX_MS);
    } else {
        state.next_scan_ms = None;
    }
}

fn connect_backoff(attempts: u32) -> u64 {
    let exponent = attempts.saturating_sub(1).min(8);
    CONNECT_BACKOFF_INITIAL_MS
        .saturating_mul(1u64 << exponent)
        .min(CONNECT_BACKOFF_MAX_MS)
}

fn fail_pending_connect(state: &mut AdapterState, message: String, now_ms: u64) {
    let Some(pending) = state.pending.as_ref() else { return };
    let attempts = pending.attempts;
    let essid = pending.target.essid.clone();
    let failure = if attempts >= MAX_CONNECT_ATTEMPTS {
        format!("connect to {essid} failed after {attempts} attempts: {message}")
    } else {
        format!("connect to {essid} failed: {message}")
    };
    state.last_error = Some(failure);
    state.connect_attempts = attempts;
    if attempts >= MAX_CONNECT_ATTEMPTS {
        state.pending = None;
        state.desired = None;
        if !state.suppressed {
            let delay = if state.scan_backoff_ms == 0 {
                SCAN_BACKOFF_INITIAL_MS
            } else {
                state.scan_backoff_ms
            };
            state.next_scan_ms = Some(now_ms.saturating_add(delay));
            state.scan_backoff_ms = delay.saturating_mul(2).min(SCAN_BACKOFF_MAX_MS);
            state.scan_settle_until_ms = None;
            state.scan_ready_for_selection = false;
        }
    } else if let Some(pending) = state.pending.as_mut() {
        pending.next_retry_ms = Some(now_ms.saturating_add(connect_backoff(attempts)));
        pending.deadline_ms = now_ms.saturating_add(CONNECT_TIMEOUT_MS);
    }
}

fn association_from_adapter(adapter: &Adapter) -> Option<Association> {
    if !adapter.is_wireless() || !adapter.link_up {
        return None;
    }
    if adapter.wifi_state != Some(WifiState::Connected) {
        return None;
    }
    let essid = adapter.essid.clone().filter(|essid| !essid.is_empty())?;
    Some(Association {
        essid,
        bssid: adapter.bssid.clone().filter(|bssid| !bssid.is_empty()),
        security: adapter.security.unwrap_or(WifiSecurity::Open),
        link_generation: adapter.link_generation,
    })
}

fn is_confirmed_disconnected(adapter: &Adapter) -> bool {
    if !adapter.is_wireless() {
        return false;
    }
    match adapter.wifi_state {
        Some(WifiState::Disconnected) => true,
        None => !adapter.link_up,
        Some(WifiState::Scanning) | Some(WifiState::Associating) => false,
        Some(WifiState::Connected) => {
            !adapter.link_up || adapter.essid.as_deref().unwrap_or("").is_empty()
        }
    }
}

fn security_rank(security: WifiSecurity) -> u8 {
    match security {
        WifiSecurity::Open => 0,
        WifiSecurity::Wpa2 => 1,
        WifiSecurity::Wpa3 => 2,
    }
}

fn candidate_cmp(a: &ScanEntry, b: &ScanEntry) -> Ordering {
    b.rssi
        .cmp(&a.rssi)
        .then_with(|| a.bssid.cmp(&b.bssid))
        .then_with(|| a.essid.cmp(&b.essid))
        .then_with(|| security_rank(b.security).cmp(&security_rank(a.security)))
        .then_with(|| a.channel.cmp(&b.channel))
}

/// Select the strongest secured entry per SSID that has saved factotum
/// credentials, then the strongest of those known SSIDs.  Unknown stronger
/// SSIDs (open or uncredentialed) never win.  Ties are deterministic.
pub fn select_known_network(
    entries: &[ScanEntry],
    saved: &BTreeSet<String>,
) -> Option<ScanEntry> {
    let mut by_ssid: BTreeMap<&str, &ScanEntry> = BTreeMap::new();
    for entry in entries {
        if entry.essid.is_empty()
            || !entry.security.is_secured()
            || !saved.contains(&entry.essid)
        {
            continue;
        }
        match by_ssid.get(entry.essid.as_str()) {
            Some(existing) if candidate_cmp(entry, existing) != Ordering::Less => {}
            _ => {
                by_ssid.insert(entry.essid.as_str(), entry);
            }
        }
    }
    by_ssid.values().min_by(|a, b| candidate_cmp(a, b)).map(|entry| (*entry).clone())
}
