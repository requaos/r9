//! Persistent DHCPv4 lifecycle state machine.
//!
//! The machine is pure: time is supplied as `now_ms`, link changes are
//! observations carrying a link generation, and exchanges are started by
//! returning [`Action`]s that a driver executes.  Every exchange token
//! captures the generation at start, so a reply that arrives after a link
//! loss or generation change is discarded without touching the interface.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::addr::{Ip, Mac};
use crate::ip::dhcp::{self, DhcpTransport, Lease};

pub const STATUS_DIR: &str = "/tmp";
pub const RETRY_BASE_MS: u64 = 1_000;
pub const RETRY_MAX_MS: u64 = 30_000;
pub const BIND_RETRY_BASE_MS: u64 = 200;
pub const BIND_RETRY_MAX_MS: u64 = 1_000;
pub const POLL_INTERVAL_MS: u64 = 200;

/// Whether an error string indicates the interface path itself is not
/// published (or has disappeared), rather than a transient exchange error.
pub fn is_interface_missing_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("interface missing")
        || lower.contains("no such interface")
        || lower.contains("no such file")
        || lower.contains("no such device")
        || lower.contains("does not exist")
        || lower.contains("not found")
        || lower.contains("no ether")
}

/// Exponential backoff capped at `max_ms` (never below `base_ms`).
pub fn retry_delay_ms(attempt: u32, base_ms: u64, max_ms: u64) -> u64 {
    let base = base_ms.max(1);
    let shift = attempt.saturating_sub(1).min(20);
    base.saturating_mul(1u64 << shift).min(max_ms.max(base))
}

/// The interface name used in `/tmp/ipconfig-<ifname>.{status,log,lock}`.
pub fn iface_name(dev: &str) -> String {
    let trimmed = dev.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

pub fn status_path_in(dir: &str, ifname: &str) -> String {
    format!("{}/ipconfig-{ifname}.status", dir.trim_end_matches('/'))
}

pub fn log_path_in(dir: &str, ifname: &str) -> String {
    format!("{}/ipconfig-{ifname}.log", dir.trim_end_matches('/'))
}

pub fn status_path(ifname: &str) -> String {
    status_path_in(STATUS_DIR, ifname)
}

pub fn log_path(ifname: &str) -> String {
    log_path_in(STATUS_DIR, ifname)
}

pub fn lock_path_in(dir: &str, ifname: &str) -> String {
    format!("{}/ipconfig-{ifname}.lock", dir.trim_end_matches('/'))
}

/// The link/association generation captured when an exchange starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Generation {
    pub link_gen: u64,
    pub assoc_gen: u64,
}

impl Generation {
    pub fn new(link_gen: u64, assoc_gen: u64) -> Generation {
        Generation { link_gen, assoc_gen }
    }
}

/// One observation of `/net/etherN/ifstats` plus wireless association state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LinkObservation {
    pub link_up: bool,
    pub associated: bool,
    pub link_gen: u64,
    pub assoc_gen: u64,
}

impl LinkObservation {
    pub fn ready(&self) -> bool {
        self.link_up && self.associated
    }

    pub fn generation(&self) -> Generation {
        Generation { link_gen: self.link_gen, assoc_gen: self.assoc_gen }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IfStats {
    pub link_up: bool,
    pub link_gen: u64,
}

/// Parse the `link: 0|1` and `linkgen: N` lines of devether's ifstats.
pub fn parse_ifstats(text: &str) -> Option<IfStats> {
    let mut link = None;
    let mut link_gen = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        match key.trim() {
            "link" => link = value.trim().parse::<u64>().ok().map(|v| v != 0),
            "linkgen" => link_gen = value.trim().parse::<u64>().ok(),
            _ => {}
        }
    }
    Some(IfStats { link_up: link?, link_gen: link_gen? })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiStatusSummary {
    pub state: String,
    pub link: String,
}

impl WifiStatusSummary {
    pub fn associated(&self) -> bool {
        self.state == "connected" && self.link == "up"
    }
}

/// Parse the `state=` and `link=` lines of devether's wifistatus.
pub fn parse_wifistatus(text: &str) -> Option<WifiStatusSummary> {
    let mut state = None;
    let mut link = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim() {
            "state" => state = Some(value.trim().to_string()),
            "link" => link = Some(value.trim().to_string()),
            _ => {}
        }
    }
    Some(WifiStatusSummary { state: state?, link: link? })
}

pub fn is_wireless_media(text: &str) -> bool {
    text.trim() == "wireless"
}

/// Combine ifstats, media and (for wireless) wifistatus into one observation.
pub fn observation_from_text(
    ifstats: &str,
    wireless: bool,
    wifistatus: Option<&str>,
    assoc_gen: u64,
) -> Result<LinkObservation, String> {
    let stats = parse_ifstats(ifstats).ok_or_else(|| "bad ifstats".to_string())?;
    let associated = if wireless {
        let status = wifistatus
            .and_then(parse_wifistatus)
            .ok_or_else(|| "bad or missing wifistatus".to_string())?;
        status.associated()
    } else {
        true
    };
    Ok(LinkObservation {
        link_up: stats.link_up,
        associated,
        link_gen: stats.link_gen,
        assoc_gen,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    Disconnected,
    WaitingInterface,
    WaitingForLink,
    Discovering,
    Bound,
    Renewing,
    Rebinding,
    Error,
}

impl LifecycleState {
    pub fn as_str(&self) -> &'static str {
        match self {
            LifecycleState::Disconnected => "disconnected",
            LifecycleState::WaitingInterface => "waiting_interface",
            LifecycleState::WaitingForLink => "waiting_for_link",
            LifecycleState::Discovering => "discovering",
            LifecycleState::Bound => "bound",
            LifecycleState::Renewing => "renewing",
            LifecycleState::Rebinding => "rebinding",
            LifecycleState::Error => "error",
        }
    }

    pub fn parse(text: &str) -> Option<LifecycleState> {
        let normalized = text.trim().to_ascii_lowercase().replace('-', "_");
        Some(match normalized.as_str() {
            "disconnected" => LifecycleState::Disconnected,
            "waiting_interface" | "waitinginterface" => LifecycleState::WaitingInterface,
            "waiting_for_link" | "waitingforlink" => LifecycleState::WaitingForLink,
            "discovering" => LifecycleState::Discovering,
            "bound" => LifecycleState::Bound,
            "renewing" => LifecycleState::Renewing,
            "rebinding" => LifecycleState::Rebinding,
            "error" => LifecycleState::Error,
            _ => return None,
        })
    }
}

impl std::fmt::Display for LifecycleState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExchangeKind {
    Discover,
    Renew,
    Rebind,
}

impl ExchangeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExchangeKind::Discover => "discover",
            ExchangeKind::Renew => "renew",
            ExchangeKind::Rebind => "rebind",
        }
    }
}

impl std::fmt::Display for ExchangeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Identifies one exchange and the generation it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExchangeToken {
    pub kind: ExchangeKind,
    pub generation: Generation,
    pub xid: u32,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Discover { token: ExchangeToken },
    Renew { token: ExchangeToken, lease: Lease },
    Rebind { token: ExchangeToken, lease: Lease },
    Apply { lease: Lease },
    Remove { lease: Lease },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleEvent {
    State { from: LifecycleState, to: LifecycleState },
    InterfaceBound { iface: String },
    InterfaceWaiting { error: String, attempt: u32, retry_in_ms: u64 },
    LinkReady { generation: Generation },
    LinkLost { generation: Generation },
    GenerationChanged { from: Generation, to: Generation },
    Discover { generation: Generation, xid: u32 },
    Renew { generation: Generation, xid: u32, ip: Ip },
    Rebind { generation: Generation, xid: u32, ip: Ip },
    Bound { generation: Generation, ip: Ip, lease_secs: u32, t1_secs: u32, t2_secs: u32 },
    Renewed { generation: Generation, ip: Ip, lease_secs: u32 },
    Rebound { generation: Generation, ip: Ip, lease_secs: u32 },
    LeaseRemoved { ip: Ip, reason: String },
    Nak { kind: ExchangeKind, ip: Option<Ip> },
    Expired { ip: Ip },
    Failure { kind: ExchangeKind, error: String, attempt: u32, retry_in_ms: u64 },
    ErrorRecorded { error: String },
    StaleResultDiscarded { kind: ExchangeKind, token_generation: Generation, current_generation: Generation },
}

impl LifecycleEvent {
    pub fn is_error(&self) -> bool {
        matches!(
            self,
            LifecycleEvent::Failure { .. }
                | LifecycleEvent::ErrorRecorded { .. }
                | LifecycleEvent::Nak { .. }
                | LifecycleEvent::InterfaceWaiting { .. }
        )
    }
}

impl std::fmt::Display for LifecycleEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LifecycleEvent::State { from, to } => write!(f, "state={to} previous={from}"),
            LifecycleEvent::InterfaceBound { iface } => write!(f, "interface_bound iface={iface}"),
            LifecycleEvent::InterfaceWaiting { error, attempt, retry_in_ms } => {
                write!(f, "interface_waiting attempt={attempt} retry_in_ms={retry_in_ms} error={error}")
            }
            LifecycleEvent::LinkReady { generation } => {
                write!(f, "link_ready link_gen={} assoc_gen={}", generation.link_gen, generation.assoc_gen)
            }
            LifecycleEvent::LinkLost { generation } => {
                write!(f, "link_lost link_gen={} assoc_gen={}", generation.link_gen, generation.assoc_gen)
            }
            LifecycleEvent::GenerationChanged { from, to } => write!(
                f,
                "generation_changed from={}/{} to={}/{}",
                from.link_gen, from.assoc_gen, to.link_gen, to.assoc_gen
            ),
            LifecycleEvent::Discover { generation, xid } => {
                write!(f, "discover link_gen={} assoc_gen={} xid={xid}", generation.link_gen, generation.assoc_gen)
            }
            LifecycleEvent::Renew { generation, xid, ip } => {
                write!(f, "renew ip={ip} link_gen={} xid={xid}", generation.link_gen)
            }
            LifecycleEvent::Rebind { generation, xid, ip } => {
                write!(f, "rebind ip={ip} link_gen={} xid={xid}", generation.link_gen)
            }
            LifecycleEvent::Bound { generation, ip, lease_secs, t1_secs, t2_secs } => write!(
                f,
                "bound ip={ip} lease_secs={lease_secs} t1_secs={t1_secs} t2_secs={t2_secs} link_gen={}",
                generation.link_gen
            ),
            LifecycleEvent::Renewed { generation, ip, lease_secs } => {
                write!(f, "renewed ip={ip} lease_secs={lease_secs} link_gen={}", generation.link_gen)
            }
            LifecycleEvent::Rebound { generation, ip, lease_secs } => {
                write!(f, "rebound ip={ip} lease_secs={lease_secs} link_gen={}", generation.link_gen)
            }
            LifecycleEvent::LeaseRemoved { ip, reason } => write!(f, "lease_removed ip={ip} reason={reason}"),
            LifecycleEvent::Nak { kind, ip } => match ip {
                Some(ip) => write!(f, "nak stage={kind} ip={ip}"),
                None => write!(f, "nak stage={kind}"),
            },
            LifecycleEvent::Expired { ip } => write!(f, "expired ip={ip}"),
            LifecycleEvent::Failure { kind, error, attempt, retry_in_ms } => {
                write!(f, "failure stage={kind} attempt={attempt} retry_in_ms={retry_in_ms} error={error}")
            }
            LifecycleEvent::ErrorRecorded { error } => write!(f, "error={error}"),
            LifecycleEvent::StaleResultDiscarded { kind, token_generation, current_generation } => write!(
                f,
                "stale_result stage={kind} token_gen={}/{} current_gen={}/{}",
                token_generation.link_gen,
                token_generation.assoc_gen,
                current_generation.link_gen,
                current_generation.assoc_gen
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleConfig {
    pub iface: String,
    pub hostname: String,
    pub retry_base_ms: u64,
    pub retry_max_ms: u64,
    pub xid_seed: u32,
}

impl LifecycleConfig {
    pub fn new(iface: impl Into<String>) -> LifecycleConfig {
        LifecycleConfig {
            iface: iface.into(),
            hostname: "r9".into(),
            retry_base_ms: RETRY_BASE_MS,
            retry_max_ms: RETRY_MAX_MS,
            xid_seed: 0x4448_4350,
        }
    }

    pub fn with_hostname(mut self, hostname: impl Into<String>) -> LifecycleConfig {
        self.hostname = hostname.into();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleStatus {
    pub iface: String,
    pub state: LifecycleState,
    pub link_gen: u64,
    pub assoc_gen: u64,
    pub ip: Option<Ip>,
    pub mask: Option<Ip>,
    pub gateway: Option<Ip>,
    pub lease_secs: Option<u32>,
    pub t1_secs: Option<u32>,
    pub t2_secs: Option<u32>,
    pub retry_count: u32,
    pub error: Option<String>,
    pub updated_ms: u64,
}

fn sanitize_value(text: &str) -> String {
    text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

impl LifecycleStatus {
    pub fn to_status_text(&self) -> String {
        let mut out = String::new();
        let mut push = |key: &str, value: &str| {
            out.push_str(key);
            out.push('=');
            out.push_str(&sanitize_value(value));
            out.push('\n');
        };
        push("iface", &self.iface);
        push("state", self.state.as_str());
        push("link_gen", &self.link_gen.to_string());
        push("assoc_gen", &self.assoc_gen.to_string());
        push("ip", &self.ip.map(|ip| ip.to_string()).unwrap_or_default());
        push("mask", &self.mask.map(|ip| ip.to_string()).unwrap_or_default());
        push("gateway", &self.gateway.map(|ip| ip.to_string()).unwrap_or_default());
        push("lease_secs", &self.lease_secs.map(|v| v.to_string()).unwrap_or_default());
        push("t1_secs", &self.t1_secs.map(|v| v.to_string()).unwrap_or_default());
        push("t2_secs", &self.t2_secs.map(|v| v.to_string()).unwrap_or_default());
        push("retry_count", &self.retry_count.to_string());
        push("error", self.error.as_deref().unwrap_or(""));
        push("updated_ms", &self.updated_ms.to_string());
        out
    }

    pub fn parse(text: &str) -> Result<LifecycleStatus, String> {
        let fields = parse_status_fields(text);
        let field = |key: &str| fields.get(key).map(String::as_str).unwrap_or("");
        let iface = field("iface");
        if iface.is_empty() {
            return Err("status file missing iface".into());
        }
        let state = LifecycleState::parse(field("state")).ok_or_else(|| "status file missing/bad state".to_string())?;
        let link_gen = field("link_gen").parse::<u64>().unwrap_or(0);
        let assoc_gen = field("assoc_gen").parse::<u64>().unwrap_or(0);
        let opt_ip = |key: &str| -> Result<Option<Ip>, String> {
            let value = field(key);
            if value.is_empty() {
                Ok(None)
            } else {
                value.parse::<Ip>().map(Some).map_err(|e| format!("bad {key} in status: {e}"))
            }
        };
        let opt_u32 = |key: &str| -> Result<Option<u32>, String> {
            let value = field(key);
            if value.is_empty() {
                Ok(None)
            } else {
                value.parse::<u32>().map(Some).map_err(|e| format!("bad {key} in status: {e}"))
            }
        };
        let error = match field("error") {
            "" => None,
            value => Some(value.to_string()),
        };
        Ok(LifecycleStatus {
            iface: iface.to_string(),
            state,
            link_gen,
            assoc_gen,
            ip: opt_ip("ip")?,
            mask: opt_ip("mask")?,
            gateway: opt_ip("gateway")?,
            lease_secs: opt_u32("lease_secs")?,
            t1_secs: opt_u32("t1_secs")?,
            t2_secs: opt_u32("t2_secs")?,
            retry_count: field("retry_count").parse::<u32>().unwrap_or(0),
            error,
            updated_ms: field("updated_ms").parse::<u64>().unwrap_or(0),
        })
    }
}

pub fn parse_status_fields(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            fields.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    fields
}

#[derive(Debug, Clone)]
struct ActiveLease {
    lease: Lease,
    expires_at_ms: u64,
    t1_at_ms: u64,
    t2_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct DhcpLifecycle {
    cfg: LifecycleConfig,
    state: LifecycleState,
    generation: Generation,
    link_up: bool,
    associated: bool,
    ready: bool,
    active: Option<ActiveLease>,
    in_flight: Option<ExchangeToken>,
    retry_kind: Option<ExchangeKind>,
    retry_at_ms: Option<u64>,
    retry_attempts: u32,
    last_error: Option<String>,
    last_updated_ms: u64,
    xid_counter: u32,
    exchange_seq: u64,
    events: Vec<LifecycleEvent>,
}

impl DhcpLifecycle {
    pub fn new(cfg: LifecycleConfig) -> DhcpLifecycle {
        DhcpLifecycle {
            cfg,
            state: LifecycleState::Disconnected,
            generation: Generation::default(),
            link_up: false,
            associated: false,
            ready: false,
            active: None,
            in_flight: None,
            retry_kind: None,
            retry_at_ms: None,
            retry_attempts: 0,
            last_error: None,
            last_updated_ms: 0,
            xid_counter: 0,
            exchange_seq: 0,
            events: Vec::new(),
        }
    }

    pub fn iface(&self) -> &str {
        &self.cfg.iface
    }

    pub fn state(&self) -> LifecycleState {
        self.state
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    pub fn lease(&self) -> Option<&Lease> {
        self.active.as_ref().map(|a| &a.lease)
    }

    pub fn in_flight(&self) -> Option<ExchangeToken> {
        self.in_flight
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn retry_attempts(&self) -> u32 {
        self.retry_attempts
    }

    pub fn retry_at_ms(&self) -> Option<u64> {
        self.retry_at_ms
    }

    pub fn take_events(&mut self) -> Vec<LifecycleEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn status(&self, now_ms: u64) -> LifecycleStatus {
        let lease = self.active.as_ref().map(|a| &a.lease);
        LifecycleStatus {
            iface: self.cfg.iface.clone(),
            state: self.state,
            link_gen: self.generation.link_gen,
            assoc_gen: self.generation.assoc_gen,
            ip: lease.map(|l| l.ip),
            mask: lease.and_then(|l| l.mask),
            gateway: lease.and_then(|l| l.routers.first().copied()),
            lease_secs: lease.map(|l| l.lease_secs),
            t1_secs: lease.map(|l| l.t1_secs),
            t2_secs: lease.map(|l| l.t2_secs),
            retry_count: self.retry_attempts,
            error: self.last_error.clone(),
            updated_ms: now_ms,
        }
    }

    fn set_state(&mut self, next: LifecycleState) {
        if self.state != next {
            let from = self.state;
            self.state = next;
            self.events.push(LifecycleEvent::State { from, to: next });
        }
    }

    fn clear_retry(&mut self) {
        self.retry_kind = None;
        self.retry_at_ms = None;
    }

    fn next_xid(&mut self) -> u32 {
        let xid = self.cfg.xid_seed.wrapping_add(self.xid_counter.wrapping_mul(0x9e37_79b9));
        self.xid_counter = self.xid_counter.wrapping_add(1);
        if xid == 0 { 1 } else { xid }
    }

    fn next_token(&mut self, kind: ExchangeKind) -> ExchangeToken {
        let seq = self.exchange_seq;
        self.exchange_seq = self.exchange_seq.wrapping_add(1);
        ExchangeToken { kind, generation: self.generation, xid: self.next_xid(), seq }
    }

    fn invalidate(&mut self, reason: &str, actions: &mut Vec<Action>) {
        self.in_flight = None;
        self.clear_retry();
        self.retry_attempts = 0;
        self.ready = false;
        if let Some(active) = self.active.take() {
            self.events.push(LifecycleEvent::LeaseRemoved { ip: active.lease.ip, reason: reason.into() });
            actions.push(Action::Remove { lease: active.lease });
        }
    }

    /// Observe the current link state.  Returns the actions the change
    /// requires (removing stale configuration or starting a fresh DORA).
    pub fn observe_link(&mut self, now_ms: u64, obs: LinkObservation) -> Vec<Action> {
        let mut actions = Vec::new();
        self.last_updated_ms = now_ms;
        let old_gen = self.generation;
        let new_gen = obs.generation();
        let was_ready = self.ready;
        let now_ready = obs.ready();

        if !now_ready {
            if was_ready || self.active.is_some() || self.in_flight.is_some() {
                if was_ready && old_gen != new_gen {
                    self.events.push(LifecycleEvent::GenerationChanged { from: old_gen, to: new_gen });
                }
                let reason = if !obs.link_up { "link down" } else if was_ready { "association lost" } else { "link not ready" };
                self.invalidate(reason, &mut actions);
                self.last_error = None;
                self.events.push(LifecycleEvent::LinkLost { generation: new_gen });
            } else if old_gen != new_gen {
                self.events.push(LifecycleEvent::GenerationChanged { from: old_gen, to: new_gen });
            }
            self.link_up = obs.link_up;
            self.associated = obs.associated;
            self.ready = false;
            self.generation = new_gen;
            let next = if obs.link_up { LifecycleState::WaitingForLink } else { LifecycleState::Disconnected };
            self.set_state(next);
            return actions;
        }

        if was_ready && old_gen == new_gen && self.ready && self.generation == new_gen {
            self.link_up = obs.link_up;
            self.associated = obs.associated;
            if self.state != LifecycleState::Error {
                self.last_error = None;
            }
            return actions;
        }

        if was_ready || self.active.is_some() || self.in_flight.is_some() {
            if old_gen != new_gen {
                self.events.push(LifecycleEvent::GenerationChanged { from: old_gen, to: new_gen });
            }
            let reason = if was_ready { "link generation changed" } else { "reconnect" };
            self.invalidate(reason, &mut actions);
        }
        self.link_up = obs.link_up;
        self.associated = obs.associated;
        self.ready = true;
        self.generation = new_gen;
        self.clear_retry();
        self.retry_attempts = 0;
        self.last_error = None;
        self.events.push(LifecycleEvent::LinkReady { generation: new_gen });
        self.start_dora(now_ms, &mut actions);
        actions
    }

    /// Advance timers and retry backoff.  Blocking exchanges are driven by
    /// the returned actions; while one is in flight this only observes time.
    pub fn tick(&mut self, now_ms: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        self.last_updated_ms = now_ms;
        if !self.ready || self.in_flight.is_some() {
            return actions;
        }
        if let Some(active) = self.active.clone() {
            if now_ms >= active.expires_at_ms {
                if let Some(old) = self.active.take() {
                    self.events.push(LifecycleEvent::Expired { ip: old.lease.ip });
                    self.events.push(LifecycleEvent::LeaseRemoved { ip: old.lease.ip, reason: "lease expired".into() });
                    actions.push(Action::Remove { lease: old.lease });
                }
                self.retry_attempts = 0;
                self.clear_retry();
                self.start_dora(now_ms, &mut actions);
                return actions;
            }
            if let Some(kind) = self.retry_kind {
                let retry_at = self.retry_at_ms.unwrap_or(now_ms);
                match kind {
                    ExchangeKind::Renew => {
                        if now_ms >= active.t2_at_ms {
                            self.start_rebind(now_ms, &mut actions);
                        } else if now_ms >= retry_at {
                            self.start_renew(now_ms, &mut actions);
                        }
                    }
                    ExchangeKind::Rebind => {
                        if now_ms >= retry_at {
                            self.start_rebind(now_ms, &mut actions);
                        }
                    }
                    ExchangeKind::Discover => {
                        if now_ms >= retry_at {
                            if let Some(old) = self.active.take() {
                                actions.push(Action::Remove { lease: old.lease });
                            }
                            self.start_dora(now_ms, &mut actions);
                        }
                    }
                }
            } else if now_ms >= active.t2_at_ms {
                self.start_rebind(now_ms, &mut actions);
            } else if now_ms >= active.t1_at_ms {
                self.start_renew(now_ms, &mut actions);
            }
            return actions;
        }

        if let Some(_kind) = self.retry_kind {
            let retry_at = self.retry_at_ms.unwrap_or(now_ms);
            if now_ms >= retry_at {
                self.start_dora(now_ms, &mut actions);
            }
            return actions;
        }
        self.start_dora(now_ms, &mut actions);
        actions
    }

    fn start_dora(&mut self, now_ms: u64, actions: &mut Vec<Action>) {
        self.last_updated_ms = now_ms;
        self.clear_retry();
        let token = self.next_token(ExchangeKind::Discover);
        self.in_flight = Some(token);
        self.set_state(LifecycleState::Discovering);
        self.events.push(LifecycleEvent::Discover { generation: token.generation, xid: token.xid });
        actions.push(Action::Discover { token });
    }

    fn start_renew(&mut self, now_ms: u64, actions: &mut Vec<Action>) {
        self.last_updated_ms = now_ms;
        let Some(active) = self.active.as_ref() else {
            self.start_dora(now_ms, actions);
            return;
        };
        let lease = active.lease.clone();
        self.clear_retry();
        let token = self.next_token(ExchangeKind::Renew);
        self.in_flight = Some(token);
        self.set_state(LifecycleState::Renewing);
        self.events.push(LifecycleEvent::Renew { generation: token.generation, xid: token.xid, ip: lease.ip });
        actions.push(Action::Renew { token, lease });
    }

    fn start_rebind(&mut self, now_ms: u64, actions: &mut Vec<Action>) {
        self.last_updated_ms = now_ms;
        let Some(active) = self.active.as_ref() else {
            self.start_dora(now_ms, actions);
            return;
        };
        let lease = active.lease.clone();
        self.clear_retry();
        let token = self.next_token(ExchangeKind::Rebind);
        self.in_flight = Some(token);
        self.set_state(LifecycleState::Rebinding);
        self.events.push(LifecycleEvent::Rebind { generation: token.generation, xid: token.xid, ip: lease.ip });
        actions.push(Action::Rebind { token, lease });
    }

    fn active_from_lease(&self, lease: &Lease, now_ms: u64) -> ActiveLease {
        let lease_ms = u64::from(lease.lease_secs).saturating_mul(1000);
        ActiveLease {
            lease: lease.clone(),
            expires_at_ms: now_ms.saturating_add(lease_ms),
            t1_at_ms: now_ms.saturating_add(u64::from(lease.t1_secs).saturating_mul(1000)),
            t2_at_ms: now_ms.saturating_add(u64::from(lease.t2_secs).saturating_mul(1000)),
        }
    }

    fn fail_exchange(&mut self, kind: ExchangeKind, err: String, now_ms: u64) {
        self.retry_attempts = self.retry_attempts.saturating_add(1);
        let delay = retry_delay_ms(self.retry_attempts, self.cfg.retry_base_ms, self.cfg.retry_max_ms);
        let retry_at = now_ms.saturating_add(delay);
        self.retry_kind = Some(kind);
        self.retry_at_ms = Some(retry_at);
        self.last_error = Some(err.clone());
        self.events.push(LifecycleEvent::Failure {
            kind,
            error: err,
            attempt: self.retry_attempts,
            retry_in_ms: delay,
        });
        self.set_state(LifecycleState::Error);
    }

    /// Complete the exchange identified by `token`.  A result from an old
    /// generation, a dropped link, or a superseded exchange is discarded.
    pub fn complete_exchange(
        &mut self,
        token: ExchangeToken,
        result: Result<Lease, String>,
        now_ms: u64,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        self.last_updated_ms = now_ms;
        let matches = self.in_flight == Some(token);
        let state_ok = matches!(token.kind, ExchangeKind::Discover) && self.state == LifecycleState::Discovering
            || matches!(token.kind, ExchangeKind::Renew) && self.state == LifecycleState::Renewing
            || matches!(token.kind, ExchangeKind::Rebind) && self.state == LifecycleState::Rebinding;
        if !matches || !self.ready || self.generation != token.generation || !state_ok {
            if matches {
                self.in_flight = None;
            }
            self.events.push(LifecycleEvent::StaleResultDiscarded {
                kind: token.kind,
                token_generation: token.generation,
                current_generation: self.generation,
            });
            return actions;
        }
        self.in_flight = None;

        match result {
            Ok(lease) => {
                if lease.ip.is_unspecified() || !lease.ip.is_v4() {
                    let err = "dhcp lease has no IPv4 address".to_string();
                    self.fail_exchange(token.kind, err, now_ms);
                    return actions;
                }
                self.retry_attempts = 0;
                self.clear_retry();
                self.last_error = None;
                let next = self.active_from_lease(&lease, now_ms);
                let event = match token.kind {
                    ExchangeKind::Discover => LifecycleEvent::Bound {
                        generation: token.generation,
                        ip: lease.ip,
                        lease_secs: lease.lease_secs,
                        t1_secs: lease.t1_secs,
                        t2_secs: lease.t2_secs,
                    },
                    ExchangeKind::Renew => {
                        LifecycleEvent::Renewed { generation: token.generation, ip: lease.ip, lease_secs: lease.lease_secs }
                    }
                    ExchangeKind::Rebind => {
                        LifecycleEvent::Rebound { generation: token.generation, ip: lease.ip, lease_secs: lease.lease_secs }
                    }
                };
                match self.active.take() {
                    Some(old) => {
                        if binding_changed(&old.lease, &lease) {
                            self.events.push(LifecycleEvent::LeaseRemoved {
                                ip: old.lease.ip,
                                reason: "address replacement".into(),
                            });
                            actions.push(Action::Remove { lease: old.lease });
                            actions.push(Action::Apply { lease });
                        }
                    }
                    None => actions.push(Action::Apply { lease }),
                }
                self.active = Some(next);
                self.events.push(event);
                self.set_state(LifecycleState::Bound);
                actions
            }
            Err(err) => {
                if dhcp::is_dhcp_nak(&err) {
                    let ip = self.active.as_ref().map(|a| a.lease.ip);
                    self.events.push(LifecycleEvent::Nak { kind: token.kind, ip });
                    if matches!(token.kind, ExchangeKind::Discover) {
                        self.fail_exchange(token.kind, err, now_ms);
                    } else {
                        if let Some(old) = self.active.take() {
                            self.events.push(LifecycleEvent::LeaseRemoved {
                                ip: old.lease.ip,
                                reason: "dhcp nak".into(),
                            });
                            actions.push(Action::Remove { lease: old.lease });
                        }
                        self.retry_attempts = 0;
                        self.retry_kind = Some(ExchangeKind::Discover);
                        self.retry_at_ms = Some(now_ms);
                        self.last_error = Some(err);
                        self.set_state(LifecycleState::Discovering);
                        actions.extend(self.tick(now_ms));
                    }
                } else {
                    self.fail_exchange(token.kind, err, now_ms);
                }
                actions
            }
        }
    }

    /// Record an observable error without changing the current binding.
    pub fn note_error(&mut self, now_ms: u64, err: String) {
        self.last_updated_ms = now_ms;
        if self.last_error.as_deref() == Some(err.as_str()) {
            return;
        }
        self.last_error = Some(err.clone());
        self.events.push(LifecycleEvent::ErrorRecorded { error: err });
    }

    /// Applying a lease failed; drop the reservation and back off before a
    /// fresh discovery.
    pub fn configuration_failed(&mut self, now_ms: u64, err: String) {
        self.last_updated_ms = now_ms;
        self.in_flight = None;
        if let Some(old) = self.active.take() {
            self.events.push(LifecycleEvent::LeaseRemoved { ip: old.lease.ip, reason: "apply failed".into() });
        }
        self.fail_exchange(ExchangeKind::Discover, err, now_ms);
    }

    pub fn abort_exchange(&mut self, now_ms: u64, err: String) {
        self.last_updated_ms = now_ms;
        self.in_flight = None;
        self.note_error(now_ms, err);
    }

    /// The interface was bound successfully; subsequent observations drive
    /// link wait, DORA and renewals.
    pub fn interface_bound(&mut self, now_ms: u64) {
        self.last_updated_ms = now_ms;
        self.clear_retry();
        self.retry_attempts = 0;
        self.last_error = None;
        self.events.push(LifecycleEvent::InterfaceBound { iface: self.cfg.iface.clone() });
        if self.state == LifecycleState::WaitingInterface {
            self.set_state(LifecycleState::Disconnected);
        }
    }

    /// The interface path is absent or disappeared.  Drop any active lease
    /// (returning the removal actions) and wait for a successful re-bind.
    pub fn interface_wait(
        &mut self,
        now_ms: u64,
        error: String,
        attempt: u32,
        retry_in_ms: u64,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        self.last_updated_ms = now_ms;
        self.in_flight = None;
        self.clear_retry();
        self.ready = false;
        self.retry_attempts = attempt;
        self.last_error = Some(error.clone());
        if let Some(active) = self.active.take() {
            self.events.push(LifecycleEvent::LeaseRemoved {
                ip: active.lease.ip,
                reason: "interface unavailable".into(),
            });
            actions.push(Action::Remove { lease: active.lease });
        }
        self.events.push(LifecycleEvent::InterfaceWaiting { error, attempt, retry_in_ms });
        self.set_state(LifecycleState::WaitingInterface);
        actions
    }
}

pub fn binding_changed(old: &Lease, new: &Lease) -> bool {
    old.ip != new.ip
        || old.mask != new.mask
        || old.routers != new.routers
        || old.dns != new.dns
        || old.domain != new.domain
}

pub trait Clock {
    fn now_ms(&mut self) -> u64;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&mut self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_millis() as u64
    }
}

pub trait TransportFactory {
    fn open(&mut self, iface: &str) -> Result<Box<dyn DhcpTransport>, String>;
}

impl<F> TransportFactory for F
where
    F: FnMut(&str) -> Result<Box<dyn DhcpTransport>, String>,
{
    fn open(&mut self, iface: &str) -> Result<Box<dyn DhcpTransport>, String> {
        self(iface)
    }
}

pub trait Configurator {
    fn apply_lease(&mut self, lease: &Lease) -> Result<(), String>;
    fn remove_lease(&mut self, lease: &Lease) -> Result<(), String>;

    fn preconfig_begin(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn preconfig_end(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn bind_interface(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn reset_binding(&mut self) {}

    fn mac(&mut self) -> Option<Mac> {
        None
    }
}

pub trait LinkMonitor {
    fn observe(&mut self) -> Result<LinkObservation, String>;
}

impl<F> LinkMonitor for F
where
    F: FnMut() -> Result<LinkObservation, String>,
{
    fn observe(&mut self) -> Result<LinkObservation, String> {
        self()
    }
}

/// Synchronous driver tying the pure state machine to a clock, transport,
/// configurator and link source.  A blocking exchange re-probes the link
/// before its result is offered to the machine, so stale generations never
/// reach the configurator.
pub struct LifecycleDriver<C: Clock, T: TransportFactory, F: Configurator, L: LinkMonitor> {
    pub machine: DhcpLifecycle,
    clock: C,
    transport: T,
    configurator: F,
    link: L,
    mac: Mac,
    host: String,
    bound: bool,
    bind_attempts: u32,
    bind_retry_at_ms: u64,
}

impl<C: Clock, T: TransportFactory, F: Configurator, L: LinkMonitor>
    LifecycleDriver<C, T, F, L>
{
    pub fn new(
        machine: DhcpLifecycle,
        clock: C,
        transport: T,
        configurator: F,
        link: L,
        mac: Mac,
        host: impl Into<String>,
    ) -> LifecycleDriver<C, T, F, L> {
        LifecycleDriver {
            machine,
            clock,
            transport,
            configurator,
            link,
            mac,
            host: host.into(),
            bound: false,
            bind_attempts: 0,
            bind_retry_at_ms: 0,
        }
    }

    pub fn now_ms(&mut self) -> u64 {
        self.clock.now_ms()
    }

    pub fn is_bound(&self) -> bool {
        self.bound
    }

    pub fn poll(&mut self) -> Vec<LifecycleEvent> {
        let now = self.clock.now_ms();
        let mut queue: VecDeque<Action> = VecDeque::new();
        if !self.bound {
            if now < self.bind_retry_at_ms {
                return self.machine.take_events();
            }
            match self.configurator.bind_interface() {
                Ok(()) => {
                    self.bound = true;
                    self.bind_attempts = 0;
                    self.bind_retry_at_ms = 0;
                    if let Some(mac) = self.configurator.mac() {
                        self.mac = mac;
                    }
                    self.machine.interface_bound(now);
                }
                Err(e) => {
                    self.bind_attempts = self.bind_attempts.saturating_add(1);
                    let delay = retry_delay_ms(self.bind_attempts, BIND_RETRY_BASE_MS, BIND_RETRY_MAX_MS);
                    let actions = self.machine.interface_wait(now, format!("bind: {e}"), self.bind_attempts, delay);
                    for action in actions {
                        if let Action::Remove { lease } = action {
                            let _ = self.configurator.remove_lease(&lease);
                        }
                    }
                    self.configurator.reset_binding();
                    self.bind_retry_at_ms = now.saturating_add(delay);
                    return self.machine.take_events();
                }
            }
        }
        match self.link.observe() {
            Ok(obs) => {
                queue.extend(self.machine.observe_link(now, obs));
                queue.extend(self.machine.tick(now));
            }
            Err(e) if is_interface_missing_error(&e) => {
                let actions =
                    self.machine.interface_wait(now, format!("interface: {e}"), 0, BIND_RETRY_BASE_MS);
                for action in actions {
                    if let Action::Remove { lease } = action {
                        let _ = self.configurator.remove_lease(&lease);
                    }
                }
                self.configurator.reset_binding();
                self.bound = false;
                self.bind_attempts = 0;
                self.bind_retry_at_ms = now.saturating_add(BIND_RETRY_BASE_MS);
                return self.machine.take_events();
            }
            Err(e) => self.machine.note_error(now, format!("link poll: {e}")),
        }
        let mut guard = 0usize;
        while let Some(action) = queue.pop_front() {
            guard += 1;
            if guard > 32 {
                let now = self.clock.now_ms();
                self.machine.abort_exchange(now, "lifecycle action loop exceeded".into());
                break;
            }
            match action {
                Action::Remove { lease } => {
                    if let Err(e) = self.configurator.remove_lease(&lease) {
                        let now = self.clock.now_ms();
                        self.machine.note_error(now, format!("remove {}: {e}", lease.ip));
                    }
                }
                Action::Apply { lease } => {
                    if let Err(e) = self.configurator.apply_lease(&lease) {
                        let _ = self.configurator.remove_lease(&lease);
                        let now = self.clock.now_ms();
                        self.machine.configuration_failed(now, format!("apply {}: {e}", lease.ip));
                    }
                }
                Action::Discover { token } => {
                    let pre = self.configurator.preconfig_begin();
                    let result = match pre {
                        Ok(()) => self.exchange(token, None),
                        Err(e) => Err(format!("preconfig: {e}")),
                    };
                    if let Err(e) = self.configurator.preconfig_end() {
                        let now = self.clock.now_ms();
                        self.machine.note_error(now, format!("preconfig remove: {e}"));
                    }
                    self.finish(token, result, &mut queue);
                }
                Action::Renew { token, lease } => {
                    let result = self.exchange(token, Some((&lease, false)));
                    self.finish(token, result, &mut queue);
                }
                Action::Rebind { token, lease } => {
                    let result = self.exchange(token, Some((&lease, true)));
                    self.finish(token, result, &mut queue);
                }
            }
        }
        self.machine.take_events()
    }

    fn exchange(&mut self, token: ExchangeToken, renewal: Option<(&Lease, bool)>) -> Result<Lease, String> {
        let iface = self.machine.iface().to_string();
        let mut transport = self.transport.open(&iface)?;
        match renewal {
            None => dhcp::dora(transport.as_mut(), self.mac, &self.host, token.xid).map(|(_, lease)| lease),
            Some((lease, false)) => {
                dhcp::renew(transport.as_mut(), self.mac, &self.host, token.xid, lease).map(|(_, lease)| lease)
            }
            Some((lease, true)) => {
                dhcp::rebind(transport.as_mut(), self.mac, &self.host, token.xid, lease).map(|(_, lease)| lease)
            }
        }
    }

    fn finish(&mut self, token: ExchangeToken, result: Result<Lease, String>, queue: &mut VecDeque<Action>) {
        let now = self.clock.now_ms();
        match self.link.observe() {
            Ok(obs) => queue.extend(self.machine.observe_link(now, obs)),
            Err(e) if is_interface_missing_error(&e) => {
                let _ = self.machine.complete_exchange(token, Err(format!("interface: {e}")), now);
                let actions =
                    self.machine.interface_wait(now, format!("interface: {e}"), 0, BIND_RETRY_BASE_MS);
                for action in actions {
                    if let Action::Remove { lease } = action {
                        let _ = self.configurator.remove_lease(&lease);
                    }
                }
                self.configurator.reset_binding();
                self.bound = false;
                self.bind_attempts = 0;
                self.bind_retry_at_ms = now.saturating_add(BIND_RETRY_BASE_MS);
                return;
            }
            Err(e) => {
                self.machine.complete_exchange(token, Err(format!("link poll after exchange: {e}")), now);
                return;
            }
        }
        let now = self.clock.now_ms();
        queue.extend(self.machine.complete_exchange(token, result, now));
    }
}

static ACTIVE_CONFIGURATORS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

fn active_configurators() -> &'static Mutex<BTreeSet<String>> {
    ACTIVE_CONFIGURATORS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// Rejects a second DHCP configurator for the same interface in this
/// process, plus an optional on-disk lock file for cross-process exclusion.
#[derive(Debug)]
pub struct ConfiguratorGuard {
    iface: String,
    lock_file: Option<PathBuf>,
    registered: bool,
}

impl ConfiguratorGuard {
    pub fn acquire(iface: &str) -> Result<ConfiguratorGuard, String> {
        ConfiguratorGuard::acquire_with(iface, None)
    }

    pub fn acquire_in(dir: &Path, iface: &str) -> Result<ConfiguratorGuard, String> {
        ConfiguratorGuard::acquire_with(iface, Some(dir))
    }

    fn acquire_with(iface: &str, dir: Option<&Path>) -> Result<ConfiguratorGuard, String> {
        let mut active = active_configurators().lock().map_err(|_| "ipconfig: guard lock poisoned".to_string())?;
        if active.contains(iface) {
            return Err(format!("another DHCP configurator is already active for {iface}"));
        }
        let mut lock_file = None;
        if let Some(dir) = dir {
            let path = dir.join(format!("ipconfig-{iface}.lock"));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    use std::io::Write as _;
                    let _ = writeln!(file, "pid={}", std::process::id());
                    lock_file = Some(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(format!(
                        "another DHCP configurator is already active for {iface} (lock {})",
                        path.display()
                    ));
                }
                Err(e) => return Err(format!("ipconfig: lock {}: {e}", path.display())),
            }
        }
        active.insert(iface.to_string());
        Ok(ConfiguratorGuard { iface: iface.to_string(), lock_file, registered: true })
    }
}

impl Drop for ConfiguratorGuard {
    fn drop(&mut self) {
        if let Some(path) = self.lock_file.take() {
            let _ = std::fs::remove_file(path);
        }
        if self.registered
            && let Ok(mut active) = active_configurators().lock()
        {
            active.remove(&self.iface);
        }
    }
}
