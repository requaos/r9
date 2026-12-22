//! Serialized controller: executes policy actions against the injected
//! `NetBackend`/`FactotumBackend`, retrieves factotum secrets just in time,
//! zeroizes them after the connect write, and reports association/DHCP state.

use std::collections::BTreeMap;

use crate::backend::{FactotumBackend, NetBackend, poll_snapshot};
use crate::policy::{
    Action, ManualCommand, PolicyInput, PolicyStatus, StickyWifiPolicy,
};
use crate::wire::WifiSecurity;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerEvent {
    pub text: String,
    pub is_error: bool,
}

impl ControllerEvent {
    pub fn info(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: false }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TransitionState {
    phase: String,
    essid: String,
    bssid: String,
    dhcp_state: String,
    dhcp_bound: bool,
    dhcp_error: String,
    last_error: String,
}

pub struct Controller {
    policy: StickyWifiPolicy,
    last_transition: BTreeMap<String, TransitionState>,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    pub fn new() -> Self {
        Self { policy: StickyWifiPolicy::new(), last_transition: BTreeMap::new() }
    }

    pub fn policy(&self) -> &StickyWifiPolicy {
        &self.policy
    }

    pub fn report(&self) -> Option<PolicyStatus> {
        self.policy.report()
    }

    pub fn reports(&self) -> Vec<PolicyStatus> {
        self.policy.reports()
    }

    pub fn apply_manual(
        &mut self,
        command: ManualCommand,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
        now_ms: u64,
    ) -> Vec<ControllerEvent> {
        let actions = self.policy.command(command, now_ms);
        let mut events = self.execute_actions(actions, net, fact, now_ms);
        events.extend(self.transition_events());
        events
    }

    pub fn tick(
        &mut self,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
        now_ms: u64,
    ) -> Vec<ControllerEvent> {
        let snapshot = poll_snapshot(net, fact);
        let mut events = Vec::new();
        let actions = match &snapshot.adapters {
            Ok(list) => self.policy.tick(&PolicyInput {
                adapters: list,
                adapter_error: None,
                scans: &snapshot.scans,
                saved: &snapshot.saved,
                now_ms,
            }),
            Err(error) => {
                events.push(ControllerEvent::error(format!("adapter snapshot failed: {error}")));
                self.policy.tick(&PolicyInput {
                    adapters: &[],
                    adapter_error: Some(error),
                    scans: &snapshot.scans,
                    saved: &snapshot.saved,
                    now_ms,
                })
            }
        };
        events.extend(self.execute_actions(actions, net, fact, now_ms));
        events.extend(self.transition_events());
        events
    }

    fn execute_actions(
        &mut self,
        actions: Vec<Action>,
        net: &mut dyn NetBackend,
        fact: &mut dyn FactotumBackend,
        now_ms: u64,
    ) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        for action in actions {
            match action {
                Action::TriggerScan { adapter } => match net.trigger_scan(&adapter) {
                    Ok(()) => events.push(ControllerEvent::info(format!("scan requested on {adapter}"))),
                    Err(error) => {
                        self.policy.note_scan_failed(&adapter, &error, now_ms);
                        events.push(ControllerEvent::error(format!(
                            "scan failed on {adapter}: {error}"
                        )));
                    }
                },
                Action::Connect { adapter, essid, security } => {
                    let result = if security == WifiSecurity::Open {
                        net.connect_wifi(&adapter, &essid, security, None)
                    } else {
                        match fact.retrieve(&essid) {
                            Ok(mut secret) => {
                                let result =
                                    net.connect_wifi(&adapter, &essid, security, Some(&secret));
                                secret.clear();
                                result
                            }
                            Err(error) => Err(format!("factotum: {error}")),
                        }
                    };
                    match result {
                        Ok(()) => {
                            self.policy.note_connect_result(&adapter, &essid, Ok(()), now_ms);
                            events.push(ControllerEvent::info(format!(
                                "connecting {adapter} to {essid} (association pending)"
                            )));
                        }
                        Err(error) => {
                            self.policy.note_connect_result(
                                &adapter,
                                &essid,
                                Err(error.clone()),
                                now_ms,
                            );
                            events.push(ControllerEvent::error(format!(
                                "connect {adapter} to {essid} failed: {error}"
                            )));
                        }
                    }
                }
                Action::Disconnect { adapter } => match net.disconnect_wifi(&adapter) {
                    Ok(()) => events
                        .push(ControllerEvent::info(format!("disconnect requested on {adapter}"))),
                    Err(error) => {
                        self.policy.note_disconnect_result(&adapter, Err(error.clone()));
                        events.push(ControllerEvent::error(format!(
                            "disconnect {adapter} failed: {error}"
                        )));
                    }
                },
                Action::Forget { essid } => match fact.forget(&essid) {
                    Ok(()) => {
                        self.policy.note_forget_result(&essid, Ok(()));
                        events.push(ControllerEvent::info(format!("forgot credential {essid}")));
                    }
                    Err(error) => {
                        self.policy.note_forget_result(&essid, Err(error.clone()));
                        events.push(ControllerEvent::error(format!(
                            "forget {essid} failed: {error}"
                        )));
                    }
                },
                Action::StartIpConfig { adapter, generation } => {
                    match net.start_ip_config(&adapter, generation) {
                        Ok(()) => {
                            self.policy.note_ip_config_result(&adapter, generation, Ok(()));
                            events.push(ControllerEvent::info(format!(
                                "ipconfig generation {generation} started on {adapter}"
                            )));
                        }
                        Err(error) => {
                            self.policy.note_ip_config_result(
                                &adapter,
                                generation,
                                Err(error.clone()),
                            );
                            events.push(ControllerEvent::error(format!(
                                "ipconfig generation {generation} failed on {adapter}: {error}"
                            )));
                        }
                    }
                }
            }
        }
        events
    }

    fn transition_events(&mut self) -> Vec<ControllerEvent> {
        let reports = self.policy.reports();
        let mut events = Vec::new();
        let mut next_transition = BTreeMap::new();
        for report in &reports {
            let adapter = report.adapter.clone().unwrap_or_default();
            let current = TransitionState {
                phase: report.phase.clone(),
                essid: report.essid.clone().unwrap_or_default(),
                bssid: report.bssid.clone().unwrap_or_default(),
                dhcp_state: report.dhcp_state.clone().unwrap_or_default(),
                dhcp_bound: report.dhcp_bound,
                dhcp_error: report.dhcp_error.clone().unwrap_or_default(),
                last_error: report.last_error.clone().unwrap_or_default(),
            };
            let previous = self.last_transition.get(&adapter).cloned();
            let phase_changed = previous.as_ref().is_none_or(|old| {
                old.phase != current.phase
                    || old.essid != current.essid
                    || old.bssid != current.bssid
            });
            let dhcp_changed = previous.as_ref().is_none_or(|old| {
                old.dhcp_error != current.dhcp_error
                    || old.dhcp_bound != current.dhcp_bound
                    || old.dhcp_state != current.dhcp_state
            });
            let error_changed = previous.as_ref().is_none_or(|old| old.last_error != current.last_error);
            if phase_changed {
                match report.phase.as_str() {
                    "waiting-for-credentials" => events.push(ControllerEvent::info(format!(
                        "{adapter}: waiting for factotum Wi-Fi credentials"
                    ))),
                    "suppressed" => events.push(ControllerEvent::info(format!(
                        "{adapter}: automation suppressed by manual disconnect"
                    ))),
                    "dhcp-bound" => events.push(ControllerEvent::info(format!(
                        "{adapter}: associated to {}; DHCP bound {}",
                        report.essid.as_deref().unwrap_or("-"),
                        report.dhcp_ip.as_deref().unwrap_or("-")
                    ))),
                    "associated" => events.push(ControllerEvent::info(format!(
                        "{adapter}: associated to {} (IP configuration pending)",
                        report.essid.as_deref().unwrap_or("-")
                    ))),
                    "connecting" => {
                        if let Some(desired) = &report.desired {
                            events.push(ControllerEvent::info(format!(
                                "{adapter}: connecting to {desired}"
                            )));
                        }
                    }
                    "scanning" => {
                        events.push(ControllerEvent::info(format!("{adapter}: scanning")))
                    }
                    "disconnected" => {
                        events.push(ControllerEvent::info(format!("{adapter}: disconnected")))
                    }
                    _ => {}
                }
            }
            if dhcp_changed && let Some(error) = &report.dhcp_error {
                events.push(ControllerEvent::error(format!("{adapter}: DHCP error: {error}")));
            }
            if error_changed
                && let Some(error) = &report.last_error
                && (error.starts_with("factotum:") || error.starts_with("adapters:"))
            {
                events.push(ControllerEvent::error(format!("{adapter}: {error}")));
            }
            next_transition.insert(adapter, current);
        }
        self.last_transition = next_transition;
        events
    }
}
