//! File-based control/status channel for the serialized `netmgr --auto`
//! daemon.  Commands carry a sequence id and never carry secrets; the daemon
//! acknowledges the latest id in its status file.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::policy::{ManualCommand, PolicyStatus};
use crate::wire::{WifiSecurity, escape_wifi_value, unescape_wifi_value};

pub const DEFAULT_CONTROL_PATH: &str = "/tmp/netmgr.auto.ctl";
pub const DEFAULT_STATUS_PATH: &str = "/tmp/netmgr.auto.status";
pub const STATUS_MAX_AGE_MS: u64 = 15_000;
pub const AUTO_POLL_MS: u64 = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlCommand {
    Connect { adapter: String, essid: String, security: WifiSecurity },
    Disconnect { adapter: String },
    Forget { essid: String },
    Reconnect { adapter: Option<String> },
    Refresh { adapter: Option<String> },
}

impl ControlCommand {
    pub fn to_manual(&self) -> ManualCommand {
        match self {
            Self::Connect { adapter, essid, security } => ManualCommand::Connect {
                adapter: adapter.clone(),
                essid: essid.clone(),
                security: *security,
            },
            Self::Disconnect { adapter } => {
                ManualCommand::Disconnect { adapter: adapter.clone() }
            }
            Self::Forget { essid } => ManualCommand::Forget { essid: essid.clone() },
            Self::Reconnect { adapter } => {
                ManualCommand::Reconnect { adapter: adapter.clone() }
            }
            Self::Refresh { adapter } => ManualCommand::Refresh { adapter: adapter.clone() },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlRequest {
    pub seq: u64,
    pub command: ControlCommand,
}

pub fn format_control_request(request: &ControlRequest) -> String {
    let mut out = String::new();
    out.push_str(&format!("seq={}\n", request.seq));
    match &request.command {
        ControlCommand::Connect { adapter, essid, security } => {
            out.push_str("op=connect\n");
            out.push_str(&format!("adapter={}\n", escape_wifi_value(adapter)));
            out.push_str(&format!("essid={}\n", escape_wifi_value(essid)));
            out.push_str(&format!("security={}\n", security.as_str()));
        }
        ControlCommand::Disconnect { adapter } => {
            out.push_str("op=disconnect\n");
            out.push_str(&format!("adapter={}\n", escape_wifi_value(adapter)));
        }
        ControlCommand::Forget { essid } => {
            out.push_str("op=forget\n");
            out.push_str(&format!("essid={}\n", escape_wifi_value(essid)));
        }
        ControlCommand::Reconnect { adapter } => {
            out.push_str("op=reconnect\n");
            if let Some(adapter) = adapter {
                out.push_str(&format!("adapter={}\n", escape_wifi_value(adapter)));
            }
        }
        ControlCommand::Refresh { adapter } => {
            out.push_str("op=refresh\n");
            if let Some(adapter) = adapter {
                out.push_str(&format!("adapter={}\n", escape_wifi_value(adapter)));
            }
        }
    }
    out
}

fn required_field<'a>(
    fields: &'a BTreeMap<&'a str, &'a str>,
    name: &str,
) -> Result<&'a str, String> {
    match fields.get(name).map(|value| value.trim()) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(format!("control request missing {name}")),
    }
}

fn optional_adapter(fields: &BTreeMap<&str, &str>) -> Result<Option<String>, String> {
    match fields.get("adapter").map(|value| value.trim()) {
        Some(value) if !value.is_empty() => unescape_wifi_value(value)
            .map(Some)
            .map_err(|error| format!("control adapter: {error}")),
        _ => Ok(None),
    }
}

pub fn parse_control_request(text: &str) -> Result<ControlRequest, String> {
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("malformed control line: {line:?}"));
        };
        let key = key.trim();
        if !matches!(key, "seq" | "op" | "adapter" | "essid" | "security") {
            continue;
        }
        fields.insert(key, value.trim());
    }
    let seq = required_field(&fields, "seq")?
        .parse::<u64>()
        .map_err(|_| "control request has bad seq".to_string())?;
    let op = required_field(&fields, "op")?;
    let decode = |name: &str| -> Result<String, String> {
        let value = required_field(&fields, name)?;
        unescape_wifi_value(value).map_err(|error| format!("control {name}: {error}"))
    };
    let command = match op {
        "connect" => {
            let adapter = decode("adapter")?;
            let essid = decode("essid")?;
            let security =
                WifiSecurity::parse(required_field(&fields, "security")?)
                    .map_err(|error| error.to_string())?;
            ControlCommand::Connect { adapter, essid, security }
        }
        "disconnect" => ControlCommand::Disconnect { adapter: decode("adapter")? },
        "forget" => ControlCommand::Forget { essid: decode("essid")? },
        "reconnect" | "enable" => ControlCommand::Reconnect { adapter: optional_adapter(&fields)? },
        "refresh" => ControlCommand::Refresh { adapter: optional_adapter(&fields)? },
        other => return Err(format!("unknown control op {other:?}")),
    };
    Ok(ControlRequest { seq, command })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoStatus {
    pub state: String,
    pub pid: u32,
    pub heartbeat_ms: u64,
    pub ack: u64,
    pub result: String,
    pub phase: String,
    pub adapter: String,
    pub suppressed: bool,
    pub desired: String,
    pub desired_manual: bool,
    pub associated: bool,
    pub essid: String,
    pub bssid: String,
    pub dhcp_generation: u64,
    pub dhcp_state: String,
    pub dhcp_bound: bool,
    pub dhcp_ip: String,
    pub dhcp_error: String,
    pub last_error: String,
}

impl AutoStatus {
    pub fn from_report(report: Option<&PolicyStatus>) -> Self {
        let mut status = Self::default();
        status.apply_report(report);
        status
    }

    pub fn apply_report(&mut self, report: Option<&PolicyStatus>) {
        match report {
            Some(report) => {
                self.phase = report.phase.clone();
                self.adapter = report.adapter.clone().unwrap_or_default();
                self.suppressed = report.suppressed;
                self.desired = report.desired.clone().unwrap_or_default();
                self.desired_manual = report.desired_manual;
                self.associated = report.associated;
                self.essid = report.essid.clone().unwrap_or_default();
                self.bssid = report.bssid.clone().unwrap_or_default();
                self.dhcp_generation = report.ip_generation.unwrap_or(0);
                self.dhcp_state = report.dhcp_state.clone().unwrap_or_default();
                self.dhcp_bound = report.dhcp_bound;
                self.dhcp_ip = report.dhcp_ip.clone().unwrap_or_default();
                self.dhcp_error = report.dhcp_error.clone().unwrap_or_default();
                self.last_error = report.last_error.clone().unwrap_or_default();
            }
            None => {
                self.phase = "no-wireless".to_string();
                self.adapter.clear();
                self.suppressed = false;
                self.desired.clear();
                self.desired_manual = false;
                self.associated = false;
                self.essid.clear();
                self.bssid.clear();
                self.dhcp_generation = 0;
                self.dhcp_state.clear();
                self.dhcp_bound = false;
                self.dhcp_ip.clear();
                self.dhcp_error.clear();
                self.last_error.clear();
            }
        }
    }
}

pub fn format_auto_status(status: &AutoStatus) -> String {
    let bool_text = |value: bool| if value { "1" } else { "0" };
    format!(
        "state={}\npid={}\nheartbeat_ms={}\nack={}\nresult={}\nphase={}\nadapter={}\nsuppressed={}\ndesired={}\ndesired_manual={}\nassociated={}\nessid={}\nbssid={}\ndhcp_generation={}\ndhcp_state={}\ndhcp_bound={}\ndhcp_ip={}\ndhcp_error={}\nlast_error={}\n",
        status.state,
        status.pid,
        status.heartbeat_ms,
        status.ack,
        escape_wifi_value(&status.result),
        status.phase,
        status.adapter,
        bool_text(status.suppressed),
        escape_wifi_value(&status.desired),
        bool_text(status.desired_manual),
        bool_text(status.associated),
        escape_wifi_value(&status.essid),
        status.bssid,
        status.dhcp_generation,
        status.dhcp_state,
        bool_text(status.dhcp_bound),
        status.dhcp_ip,
        escape_wifi_value(&status.dhcp_error),
        escape_wifi_value(&status.last_error),
    )
}

fn parse_bool(text: &str) -> bool {
    matches!(text.trim(), "1" | "true" | "yes")
}

pub fn parse_auto_status(text: &str) -> AutoStatus {
    let mut status = AutoStatus::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        let value = value.trim();
        match key {
            "state" => status.state = value.to_string(),
            "pid" => status.pid = value.parse().unwrap_or(0),
            "heartbeat_ms" => status.heartbeat_ms = value.parse().unwrap_or(0),
            "ack" => status.ack = value.parse().unwrap_or(0),
            "result" => {
                status.result =
                    unescape_wifi_value(value).unwrap_or_else(|_| value.to_string())
            }
            "phase" => status.phase = value.to_string(),
            "adapter" => status.adapter = value.to_string(),
            "suppressed" => status.suppressed = parse_bool(value),
            "desired" => {
                status.desired = unescape_wifi_value(value).unwrap_or_else(|_| value.to_string())
            }
            "desired_manual" => status.desired_manual = parse_bool(value),
            "associated" => status.associated = parse_bool(value),
            "essid" => {
                status.essid = unescape_wifi_value(value).unwrap_or_else(|_| value.to_string())
            }
            "bssid" => status.bssid = value.to_string(),
            "dhcp_generation" => status.dhcp_generation = value.parse().unwrap_or(0),
            "dhcp_state" => status.dhcp_state = value.to_string(),
            "dhcp_bound" => status.dhcp_bound = parse_bool(value),
            "dhcp_ip" => status.dhcp_ip = value.to_string(),
            "dhcp_error" => {
                status.dhcp_error =
                    unescape_wifi_value(value).unwrap_or_else(|_| value.to_string())
            }
            "last_error" => {
                status.last_error =
                    unescape_wifi_value(value).unwrap_or_else(|_| value.to_string())
            }
            _ => {}
        }
    }
    status
}

pub fn status_is_active(status: &AutoStatus, now_ms: u64, max_age_ms: u64) -> bool {
    status.state == "running"
        && status.heartbeat_ms > 0
        && now_ms.saturating_sub(status.heartbeat_ms) <= max_age_ms
}

pub fn wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let temp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&temp, text).map_err(|error| format!("{}: {error}", temp.display()))?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("{}: {error}", path.display())
    })
}

pub fn write_control_request(path: &Path, request: &ControlRequest) -> Result<(), String> {
    write_atomic(path, &format_control_request(request))
}

pub fn read_control_request(path: &Path) -> Result<Option<ControlRequest>, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse_control_request(&text).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn write_auto_status(path: &Path, status: &AutoStatus) -> Result<(), String> {
    write_atomic(path, &format_auto_status(status))
}

pub fn read_auto_status(path: &Path) -> Option<AutoStatus> {
    fs::read_to_string(path).ok().map(|text| parse_auto_status(&text))
}
