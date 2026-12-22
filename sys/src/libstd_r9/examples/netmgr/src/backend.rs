//! Network and factotum backends: live `/net`/`#l` and `/mnt/factotum`
//! implementations of Contracts A and B, plus programmable mocks for host
//! tests.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use crate::model::{Adapter, IpMode, Media};
use crate::secret::{SecretString, zeroize_string, zeroize_vec};
use crate::wire::{
    MAX_ETHERS, ScanEntry, WifiSecurity, WifiState, WifiStatus, format_delkey_ctl_line,
    format_key_ctl_line, format_rpc_read, format_rpc_start, format_wifictl_connect,
    format_wifictl_disconnect, format_wifictl_scan, parse_rpc_read_reply, parse_rpc_start_reply,
    parse_saved_essids, parse_wifi_scan, parse_wifi_status, validate_wifi_credential_value,
};

/// Read a file in 4096-byte chunks (matching Plan 9 cat/Biobuf).  Synthetic
/// device files report stat length 0; a short initial probe would hit the
/// server's whole-line read cutoff.
fn read_text_file(path: &PathBuf) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(out)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "file is not UTF-8"))
}

/// Parsed `/tmp/ipconfig-<adapter>.status` record written by WS-D's
/// persistent `ipconfig -L` lifecycle (key=value lines).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DhcpStatus {
    pub iface: Option<String>,
    pub state: String,
    pub link_gen: Option<u64>,
    pub ip: Option<String>,
    pub mask: Option<String>,
    pub gateway: Option<String>,
    pub lease_secs: Option<u64>,
    pub error: Option<String>,
}

impl DhcpStatus {
    pub fn error(message: impl Into<String>) -> Self {
        Self { state: "error".to_string(), error: Some(message.into()), ..Self::default() }
    }

    /// True only when the status file reports an applied IPv4 lease; an
    /// association alone is never reported as IP connectivity.
    pub fn is_bound(&self) -> bool {
        if self.error.is_some() || self.ip.is_none() {
            return false;
        }
        let state = self.state.to_ascii_lowercase();
        state == "bound" || state == "renewing" || state == "rebinding"
    }

    pub fn is_error(&self) -> bool {
        self.error.is_some()
            || self.state.eq_ignore_ascii_case("error")
            || self.state.eq_ignore_ascii_case("failed")
    }

    pub fn summary(&self) -> String {
        let state = if self.state.is_empty() { "unknown" } else { self.state.as_str() };
        let mut text = format!("dhcp: {state}");
        if let Some(ip) = &self.ip {
            text.push(' ');
            text.push_str(ip);
        }
        if let Some(error) = &self.error {
            text.push_str(" (");
            text.push_str(error);
            text.push(')');
        }
        text
    }
}

fn iface_matches(status_iface: &str, adapter: &str) -> bool {
    let base = status_iface.rsplit('/').next().unwrap_or(status_iface);
    base.is_empty() || base == adapter
}

/// Parse the persistent ipconfig status file tolerantly: unknown keys,
/// blank lines, malformed lines and malformed numeric fields are ignored;
/// a missing state becomes `unknown`.  An `iface` naming another adapter is
/// surfaced as an error rather than silently claiming that adapter's lease.
pub fn parse_ipconfig_status(text: &str, adapter: &str) -> DhcpStatus {
    let mut status = DhcpStatus::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "iface" if !value.is_empty() => status.iface = Some(value.to_string()),
            "state" if !value.is_empty() => status.state = value.to_string(),
            "link_gen" => status.link_gen = value.parse::<u64>().ok(),
            "ip" if !value.is_empty() => status.ip = Some(value.to_string()),
            "mask" if !value.is_empty() => status.mask = Some(value.to_string()),
            "gateway" if !value.is_empty() => status.gateway = Some(value.to_string()),
            "lease_secs" => status.lease_secs = value.parse::<u64>().ok(),
            "error" if !value.is_empty() => status.error = Some(value.to_string()),
            _ => {}
        }
    }
    if status.state.is_empty() {
        status.state =
            if status.error.is_some() { "error".to_string() } else { "unknown".to_string() };
    }
    if let Some(iface) = &status.iface
        && !iface_matches(iface, adapter)
        && status.error.is_none()
    {
        status.error = Some(format!("ipconfig status iface {iface} does not match {adapter}"));
    }
    status
}

pub trait NetBackend {
    fn list_adapters(&mut self) -> Result<Vec<Adapter>, String>;
    fn scan_wifi(&mut self, adapter: &str) -> Result<Vec<ScanEntry>, String>;
    fn trigger_scan(&mut self, adapter: &str) -> Result<(), String>;
    fn connect_wifi(
        &mut self,
        adapter: &str,
        essid: &str,
        security: WifiSecurity,
        psk: Option<&SecretString>,
    ) -> Result<(), String>;
    fn disconnect_wifi(&mut self, adapter: &str) -> Result<(), String>;
    /// Start one persistent IP configuration generation after a confirmed
    /// association.  Implementations must not start DHCP before association.
    fn start_ip_config(&mut self, adapter: &str, generation: u64) -> Result<(), String>;
    /// Read the latest DHCP lifecycle status for an adapter.  `Ok(None)`
    /// means no status file exists yet; I/O errors are returned as `Err`.
    fn dhcp_status(&mut self, adapter: &str) -> Result<Option<DhcpStatus>, String>;
}

pub trait FactotumBackend {
    fn list_saved(&mut self) -> Result<Vec<String>, String>;
    fn retrieve(&mut self, essid: &str) -> Result<SecretString, String>;
    fn store(&mut self, essid: &str, secret: &SecretString) -> Result<(), String>;
    fn forget(&mut self, essid: &str) -> Result<(), String>;
}

#[derive(Clone, Debug)]
pub struct BackendSnapshot {
    pub adapters: Result<Vec<Adapter>, String>,
    pub scans: BTreeMap<String, Result<Vec<ScanEntry>, String>>,
    pub saved: Result<Vec<String>, String>,
}

/// Collect one non-blocking polling snapshot from fresh backend calls.
pub fn poll_snapshot(net: &mut dyn NetBackend, fact: &mut dyn FactotumBackend) -> BackendSnapshot {
    let mut adapters = net.list_adapters();
    let mut scans = BTreeMap::new();
    if let Ok(list) = &mut adapters {
        for adapter in list.iter_mut() {
            match net.dhcp_status(&adapter.name) {
                Ok(Some(status)) => adapter.dhcp = Some(status),
                Ok(None) => adapter.dhcp = None,
                Err(error) => {
                    adapter.dhcp = Some(DhcpStatus::error(format!("ipconfig status: {error}")));
                }
            }
            if adapter.is_wireless() {
                let result = net.scan_wifi(&adapter.name);
                scans.insert(adapter.name.clone(), result);
            }
        }
    }
    let saved = fact.list_saved().map(|list| {
        let mut out = Vec::new();
        for essid in list {
            if !out.contains(&essid) {
                out.push(essid);
            }
        }
        out
    });
    BackendSnapshot { adapters, scans, saved }
}

// ---------------------------------------------------------------------------
// Host-testable live file parsers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EtherStats {
    pub link_up: Option<bool>,
    pub speed_mbps: Option<u32>,
    pub addr: Option<String>,
    pub link_generation: Option<u64>,
}

pub fn parse_ether_stats(text: &str) -> EtherStats {
    let mut stats = EtherStats::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "link" => stats.link_up = value.parse::<i32>().ok().map(|v| v != 0),
            "mbps" => stats.speed_mbps = value.parse::<u32>().ok(),
            "addr" => stats.addr = Some(value.to_string()),
            "linkgen" => stats.link_generation = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    stats
}

pub fn normalize_mac(text: &str) -> String {
    let raw = text.trim().to_ascii_lowercase();
    if raw.contains(':') {
        return raw;
    }
    if raw.len() == 12 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(17);
        for (i, chunk) in raw.as_bytes().chunks(2).enumerate() {
            if i > 0 {
                out.push(':');
            }
            out.push(chunk[0] as char);
            out.push(chunk[1] as char);
        }
        return out;
    }
    raw
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpifcAddress {
    pub local: String,
    pub mask: String,
    pub remote: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IpifcStatus {
    pub device: Option<String>,
    pub addrs: Vec<IpifcAddress>,
}

/// Parse `/net/ipifc/N/status`: a `device <name> ...` line followed by
/// TAB-indented `local mask remote valid preflt` lines.
pub fn parse_ipifc_status(text: &str) -> IpifcStatus {
    let mut status = IpifcStatus::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("device ") {
            let mut tokens = rest.split_whitespace();
            if let Some(first) = tokens.next()
                && first != "maxtu"
            {
                status.device = Some(first.to_string());
            }
            continue;
        }
        if line.starts_with('\t') || line.starts_with(' ') {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() >= 3 {
                status.addrs.push(IpifcAddress {
                    local: fields[0].to_string(),
                    mask: fields[1].to_string(),
                    remote: fields[2].to_string(),
                });
            }
        }
    }
    status
}

/// Parse the fallback `/net/ipifc/N/local` shape (`local -> links...`).
pub fn parse_ipifc_local(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(token) = line.split_whitespace().next() else {
            continue;
        };
        if token != "->" {
            out.push(token.to_string());
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteEntry {
    pub target: String,
    pub mask: String,
    pub gateway: String,
    pub ifc: Option<u32>,
}

/// Parse `/net/iproute`: target mask nexthop flags tag ifc.
pub fn parse_iproute(text: &str) -> Vec<RouteEntry> {
    let mut routes = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let ifc = fields.last().and_then(|field| field.parse::<u32>().ok());
        routes.push(RouteEntry {
            target: fields[0].to_string(),
            mask: fields[1].to_string(),
            gateway: fields[2].to_string(),
            ifc,
        });
    }
    routes
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NdbRecord {
    pub attrs: Vec<(String, String)>,
}

impl NdbRecord {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    pub fn get_all(&self, name: &str) -> Vec<String> {
        self.attrs.iter().filter(|(key, _)| key == name).map(|(_, value)| value.clone()).collect()
    }
}

pub fn parse_ndb(text: &str) -> Vec<NdbRecord> {
    let mut records = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut attrs = Vec::new();
        for word in trimmed.split_whitespace() {
            if let Some((key, value)) = word.split_once('=') {
                attrs.push((key.to_string(), value.to_string()));
            }
        }
        if !attrs.is_empty() {
            records.push(NdbRecord { attrs });
        }
    }
    records
}

/// Best-effort DHCP/static hint parser for `/net/ipconfig` or a similar
/// per-interface control record.
pub fn parse_ip_mode_hint(text: &str, adapter: &str, ipv4: Option<&str>) -> Option<IpMode> {
    let adapter_lower = adapter.to_ascii_lowercase();
    let nonempty_lines = text.lines().filter(|line| !line.trim().is_empty()).count();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let mode = if lower
            .split_whitespace()
            .any(|token| token == "dhcp" || token.ends_with("=dhcp") || token == "mode:dhcp")
            || lower.contains("mode=dhcp")
        {
            Some(IpMode::Dhcp)
        } else if lower
            .split_whitespace()
            .any(|token| token == "static" || token.ends_with("=static") || token == "mode:static")
            || lower.contains("mode=static")
        {
            Some(IpMode::Static)
        } else {
            None
        };
        let Some(mode) = mode else {
            continue;
        };
        let mentions = lower.contains(&adapter_lower)
            || ipv4.is_some_and(|ip| lower.contains(&ip.to_ascii_lowercase()));
        let has_other_device = lower
            .split_whitespace()
            .any(|token| token.contains("ether") && !token.contains(&adapter_lower));
        if mentions || (nonempty_lines == 1 && !has_other_device) {
            return Some(mode);
        }
    }
    None
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IpDetails {
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    pub netmask: Option<String>,
    pub gateway: Option<String>,
    pub dns: Vec<String>,
    pub ip_mode: IpMode,
    pub conv: Option<u32>,
}

fn default_route_gateway(routes: &[RouteEntry], conv: Option<u32>, has_v4: bool) -> Option<String> {
    for route in routes {
        let is_v4_default = (route.target == "0.0.0.0" || route.target == "0")
            && (route.mask == "0.0.0.0" || route.mask == "0");
        let is_v6_default = route.target == "::" && (route.mask == "::" || route.mask == "0");
        let wanted = if has_v4 { is_v4_default } else { is_v6_default };
        if !wanted {
            continue;
        }
        if route.gateway == "0.0.0.0" || route.gateway == "::" || route.gateway.is_empty() {
            continue;
        }
        if let Some(route_conv) = route.ifc
            && conv.is_some()
            && conv != Some(route_conv)
        {
            continue;
        }
        return Some(route.gateway.clone());
    }
    None
}

/// Compose IP details from parsed ipifc status, routes and ndb records.
pub fn build_ip_details(
    status: &IpifcStatus,
    conv: Option<u32>,
    routes: &[RouteEntry],
    records: &[NdbRecord],
    mode_hint: Option<IpMode>,
) -> IpDetails {
    let mut details = IpDetails { conv, ..IpDetails::default() };
    for addr in &status.addrs {
        if details.ipv4.is_none() && addr.local.contains('.') && addr.local != "0.0.0.0" {
            details.ipv4 = Some(addr.local.clone());
            if !addr.mask.is_empty() && addr.mask != "0.0.0.0" {
                details.netmask = Some(addr.mask.clone());
            }
        } else if details.ipv6.is_none()
            && addr.local.contains(':')
            && addr.local != "::"
            && !addr.local.starts_with("fe80:")
        {
            details.ipv6 = Some(addr.local.clone());
            if details.netmask.is_none() && !addr.mask.is_empty() {
                details.netmask = Some(addr.mask.clone());
            }
        }
    }
    if details.ipv4.is_none() && details.ipv6.is_none() {
        for addr in &status.addrs {
            if details.ipv6.is_none() && addr.local.contains(':') && addr.local != "::" {
                details.ipv6 = Some(addr.local.clone());
                if details.netmask.is_none() && !addr.mask.is_empty() {
                    details.netmask = Some(addr.mask.clone());
                }
            }
        }
    }
    let matching_record = records.iter().find(|record| {
        let ip = record.get("ip");
        (details.ipv4.is_some() && ip == details.ipv4.as_deref())
            || (details.ipv6.is_some() && ip == details.ipv6.as_deref())
    });
    if let Some(record) = matching_record {
        details.dns = record.get_all("dns");
        if details.gateway.is_none() {
            details.gateway = record.get("gw").map(str::to_string);
        }
        if let Some(mode) = record.get("mode") {
            match mode.to_ascii_lowercase().as_str() {
                "dhcp" => details.ip_mode = IpMode::Dhcp,
                "static" => details.ip_mode = IpMode::Static,
                _ => {}
            }
        } else if record.attrs.iter().any(|(key, _)| key == "dhcp") {
            details.ip_mode = IpMode::Dhcp;
        }
    }
    if details.ip_mode == IpMode::Unknown {
        if let Some(hint) = mode_hint {
            details.ip_mode = hint;
        } else if details.ipv4.is_some() || details.ipv6.is_some() {
            details.ip_mode = IpMode::Static;
        }
    }
    if details.gateway.is_none() {
        details.gateway = default_route_gateway(routes, conv, details.ipv4.is_some());
    }
    details
}

// ---------------------------------------------------------------------------
// Live backend: Contract A (#l / /net)
// ---------------------------------------------------------------------------

struct DhcpChild {
    child: Child,
    generation: u64,
}

struct DhcpExit {
    _generation: u64,
    error: Option<String>,
}

pub struct LiveNetBackend {
    roots: Vec<String>,
    ipconfig_bin: PathBuf,
    status_dir: PathBuf,
    log_dir: PathBuf,
    host: String,
    children: BTreeMap<String, DhcpChild>,
    exits: BTreeMap<String, DhcpExit>,
}

impl Default for LiveNetBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LiveNetBackend {
    fn drop(&mut self) {
        let children = std::mem::take(&mut self.children);
        for (_, mut running) in children {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }
}

impl LiveNetBackend {
    pub fn new() -> Self {
        let host = std::env::var("sysname")
            .or_else(|_| std::env::var("site"))
            .unwrap_or_else(|_| "r9".to_string());
        Self {
            roots: vec!["#l".to_string(), "/net".to_string()],
            ipconfig_bin: PathBuf::from("/bin/ipconfig"),
            status_dir: PathBuf::from("/tmp"),
            log_dir: PathBuf::from("/tmp"),
            host,
            children: BTreeMap::new(),
            exits: BTreeMap::new(),
        }
    }

    pub fn with_roots<I, S>(roots: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut backend = Self::new();
        backend.roots = roots.into_iter().map(Into::into).collect();
        backend
    }

    /// Override the ipconfig executable, status/log directories and DHCP
    /// hostname for host tests or alternate deployments.
    pub fn with_ipconfig(
        mut self,
        bin: impl Into<PathBuf>,
        status_dir: impl Into<PathBuf>,
        log_dir: impl Into<PathBuf>,
        host: impl Into<String>,
    ) -> Self {
        self.ipconfig_bin = bin.into();
        self.status_dir = status_dir.into();
        self.log_dir = log_dir.into();
        self.host = host.into();
        self
    }

    fn status_path(&self, adapter: &str) -> PathBuf {
        self.status_dir.join(format!("ipconfig-{adapter}.status"))
    }

    fn lock_path(&self, adapter: &str) -> PathBuf {
        self.status_dir.join(format!("ipconfig-{adapter}.lock"))
    }

    fn log_path(&self, adapter: &str) -> PathBuf {
        self.log_dir.join(format!("netmgr-ipconfig-{adapter}.log"))
    }

    /// Adopt an existing lifecycle daemon (normally the declarative network
    /// hook's `ipconfig -L -6`) instead of spawning a competing configurator.
    fn existing_lifecycle_active(&self, adapter: &str) -> bool {
        let lock = self.lock_path(adapter);
        let text = match read_text_file(&lock) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        };
        if !std::path::Path::new("/proc").is_dir() {
            return true;
        }
        let pid = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("pid="))
            .and_then(|value| value.trim().parse::<u32>().ok());
        match pid {
            Some(pid) if std::path::Path::new(&format!("/proc/{pid}/status")).is_file() => true,
            _ => {
                let _ = fs::remove_file(&lock);
                false
            }
        }
    }

    fn check_child(&mut self, adapter: &str) {
        let mut finished: Option<(u64, Option<i32>, bool, Option<String>)> = None;
        if let Some(running) = self.children.get_mut(adapter) {
            match running.child.try_wait() {
                Ok(Some(status)) => {
                    finished = Some((
                        running.generation,
                        status.code(),
                        status.success(),
                        None,
                    ));
                }
                Ok(None) => {}
                Err(error) => {
                    finished = Some((
                        running.generation,
                        None,
                        false,
                        Some(format!("ipconfig wait failed: {error}")),
                    ));
                }
            }
        }
        if let Some((generation, code, success, wait_error)) = finished {
            self.children.remove(adapter);
            let mut error = wait_error;
            if !success && error.is_none() {
                error = Some(match code {
                    Some(code) => {
                        format!("ipconfig generation {generation} exited with status {code}")
                    }
                    None => "ipconfig terminated without exit status".to_string(),
                });
            }
            self.exits.insert(
                adapter.to_string(),
                DhcpExit { _generation: generation, error },
            );
        }
    }

    fn stop_child(&mut self, adapter: &str) {
        if let Some(mut running) = self.children.remove(adapter) {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }

    fn log_tail(&self, adapter: &str) -> Option<String> {
        let text = read_text_file(&self.log_path(adapter)).ok()?;
        let line = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())?;
        let mut out: String = line.chars().take(200).collect();
        if out.len() < line.len() {
            out.push_str("...");
        }
        Some(out)
    }

    fn ether_root(&self, adapter: &str) -> Option<String> {
        for root in &self.roots {
            let path = PathBuf::from(root).join(adapter);
            if fs::metadata(&path).is_ok() || read_text_file(&path.join("media")).is_ok() {
                return Some(root.clone());
            }
        }
        None
    }

    fn net_root(&self) -> String {
        for root in &self.roots {
            if fs::metadata(PathBuf::from(root).join("ipifc")).is_ok() {
                return root.clone();
            }
        }
        for root in &self.roots {
            if root == "/net" || root.ends_with("/net") {
                return root.clone();
            }
        }
        self.roots.last().cloned().unwrap_or_else(|| "/net".to_string())
    }

    fn write_ether(&self, adapter: &str, file: &str, data: &str) -> Result<(), String> {
        let mut last_error = None;
        let mut found_dir = false;
        for root in &self.roots {
            let dir = PathBuf::from(root).join(adapter);
            if fs::metadata(&dir).is_err() {
                continue;
            }
            found_dir = true;
            let path = dir.join(file);
            let result = OpenOptions::new().write(true).open(&path).and_then(|mut handle| {
                handle.write_all(data.as_bytes())?;
                handle.flush()
            });
            match result {
                Ok(()) => return Ok(()),
                Err(error) => last_error = Some(format!("{path:?}: {error}")),
            }
        }
        if !found_dir {
            return Err(format!("no such interface {adapter}"));
        }
        Err(last_error.unwrap_or_else(|| format!("wifictl write failed for {adapter}")))
    }

    fn read_adapter(
        &self,
        name: &str,
        routes: &[RouteEntry],
        records: &[NdbRecord],
        hint: &str,
    ) -> Option<Adapter> {
        let root = self.ether_root(name)?;
        let dir = PathBuf::from(&root).join(name);
        let media_text = read_text_file(&dir.join("media")).unwrap_or_default();
        let media = Media::parse(&media_text).unwrap_or(Media::Wired);
        let mut adapter = Adapter::new(name, media);
        let addr_text = read_text_file(&dir.join("addr")).unwrap_or_default();
        let stats_text = read_text_file(&dir.join("stats")).unwrap_or_default();
        let ifstats_text = read_text_file(&dir.join("ifstats")).unwrap_or_default();
        let stats = parse_ether_stats(&stats_text);
        let ifstats = parse_ether_stats(&ifstats_text);
        let raw_mac = if !addr_text.trim().is_empty() {
            addr_text.trim().to_string()
        } else {
            stats.addr.clone().unwrap_or_else(|| ifstats.addr.clone().unwrap_or_default())
        };
        adapter.mac = normalize_mac(&raw_mac);
        adapter.speed_mbps = stats.speed_mbps.or(ifstats.speed_mbps);
        adapter.link_generation = ifstats.link_generation.or(stats.link_generation);
        adapter.link_up = stats.link_up.or(ifstats.link_up).unwrap_or(false);
        match self.read_dhcp_status(name) {
            Ok(status) => adapter.dhcp = status,
            Err(error) => adapter.dhcp = Some(DhcpStatus::error(error)),
        }
        if media == Media::Wireless {
            let status_text = read_text_file(&dir.join("wifistatus")).unwrap_or_default();
            let status = parse_wifi_status(&status_text).unwrap_or_else(|_| WifiStatus {
                link_up: adapter.link_up,
                state: if adapter.link_up { WifiState::Connected } else { WifiState::Disconnected },
                ..WifiStatus::default()
            });
            adapter.link_up = status.link_up;
            adapter.wifi_state = Some(status.state);
            adapter.essid = if status.essid.is_empty() { None } else { Some(status.essid) };
            adapter.bssid = if status.bssid.is_empty() { None } else { Some(status.bssid) };
            adapter.security = Some(status.security);
            adapter.rssi = if status.rssi != 0 { Some(status.rssi) } else { None };
            adapter.channel = if status.channel != 0 { Some(status.channel) } else { None };
        }
        let ip = self.ip_details(name, &dir, routes, records, hint);
        adapter.ipv4 = ip.ipv4;
        adapter.ipv6 = ip.ipv6;
        adapter.netmask = ip.netmask;
        adapter.gateway = ip.gateway;
        adapter.dns = ip.dns;
        adapter.ip_mode = ip.ip_mode;
        Some(adapter)
    }

    fn ip_details(
        &self,
        adapter_name: &str,
        _ether_dir: &PathBuf,
        routes: &[RouteEntry],
        records: &[NdbRecord],
        hint: &str,
    ) -> IpDetails {
        let net_root = PathBuf::from(self.net_root());
        let mut matched: Option<(u32, IpifcStatus)> = None;
        for conv in 0..32u32 {
            let status_path = net_root.join("ipifc").join(conv.to_string()).join("status");
            let Ok(text) = read_text_file(&status_path) else {
                continue;
            };
            let status = parse_ipifc_status(&text);
            let Some(device) = status.device.as_deref() else {
                continue;
            };
            let base = device.rsplit('/').next().unwrap_or(device);
            if base == adapter_name {
                matched = Some((conv, status));
                break;
            }
        }
        let Some((conv, status)) = matched else {
            return IpDetails::default();
        };
        let ipv4_preview = status
            .addrs
            .iter()
            .find(|a| a.local.contains('.') && a.local != "0.0.0.0")
            .map(|a| a.local.clone());
        let mode_hint = parse_ip_mode_hint(hint, adapter_name, ipv4_preview.as_deref());
        build_ip_details(&status, Some(conv), routes, records, mode_hint)
    }

    fn read_dhcp_status(&self, adapter: &str) -> Result<Option<DhcpStatus>, String> {
        let path = self.status_path(adapter);
        match read_text_file(&path) {
            Ok(text) => Ok(Some(parse_ipconfig_status(&text, adapter))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("ipconfig status {}: {error}", path.display())),
        }
    }
}

impl NetBackend for LiveNetBackend {
    fn list_adapters(&mut self) -> Result<Vec<Adapter>, String> {
        let net_root = PathBuf::from(self.net_root());
        let hint = read_text_file(&net_root.join("ipconfig")).unwrap_or_default();
        let routes = read_text_file(&net_root.join("iproute"))
            .map(|text| parse_iproute(&text))
            .unwrap_or_default();
        let records =
            read_text_file(&net_root.join("ndb")).map(|text| parse_ndb(&text)).unwrap_or_default();
        let mut adapters = Vec::new();
        for index in 0..MAX_ETHERS {
            let name = format!("ether{index}");
            if let Some(adapter) = self.read_adapter(&name, &routes, &records, &hint) {
                adapters.push(adapter);
            }
        }
        Ok(adapters)
    }

    fn scan_wifi(&mut self, adapter: &str) -> Result<Vec<ScanEntry>, String> {
        let root =
            self.ether_root(adapter).ok_or_else(|| format!("no such interface {adapter}"))?;
        let path = PathBuf::from(root).join(adapter).join("wifiscan");
        let text = read_text_file(&path).map_err(|e| format!("wifiscan: {e}"))?;
        parse_wifi_scan(&text).map_err(|e| format!("wifiscan: {e}"))
    }

    fn trigger_scan(&mut self, adapter: &str) -> Result<(), String> {
        self.write_ether(adapter, "wifictl", &format_wifictl_scan())
    }

    fn connect_wifi(
        &mut self,
        adapter: &str,
        essid: &str,
        security: WifiSecurity,
        psk: Option<&SecretString>,
    ) -> Result<(), String> {
        let mut line = format_wifictl_connect(essid, security, psk.map(|s| s.expose()))
            .map_err(|e| e.to_string())?;
        let result = self.write_ether(adapter, "wifictl", &line);
        zeroize_string(&mut line);
        result
    }

    fn disconnect_wifi(&mut self, adapter: &str) -> Result<(), String> {
        self.write_ether(adapter, "wifictl", &format_wifictl_disconnect())
    }

    fn start_ip_config(&mut self, adapter: &str, generation: u64) -> Result<(), String> {
        if self.ether_root(adapter).is_none() {
            return Err(format!("no such interface {adapter}"));
        }
        if self.existing_lifecycle_active(adapter) {
            return Ok(());
        }
        self.stop_child(adapter);
        self.exits.remove(adapter);
        fs::create_dir_all(&self.log_dir)
            .map_err(|error| format!("ipconfig log dir {}: {error}", self.log_dir.display()))?;
        let log_path = self.log_path(adapter);
        let mut log = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .map_err(|error| format!("ipconfig log {}: {error}", log_path.display()))?;
        let _ = writeln!(
            log,
            "netmgr: starting ipconfig generation {generation} for /net/{adapter}"
        );
        let stderr_log = log
            .try_clone()
            .map_err(|error| format!("ipconfig log {}: {error}", log_path.display()))?;
        let mut command = Command::new(&self.ipconfig_bin);
        command
            .args(["-L", "-6", "-h", &self.host, "ether", &format!("/net/{adapter}")])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr_log));
        match command.spawn() {
            Ok(child) => {
                self.children.insert(adapter.to_string(), DhcpChild { child, generation });
                Ok(())
            }
            Err(error) => Err(format!(
                "ipconfig spawn {} failed: {error}",
                self.ipconfig_bin.display()
            )),
        }
    }

    fn dhcp_status(&mut self, adapter: &str) -> Result<Option<DhcpStatus>, String> {
        self.check_child(adapter);
        let mut status = self.read_dhcp_status(adapter)?;
        if let Some(exit) = self.exits.get(adapter) {
            if let Some(failure) = exit.error.clone() {
                let mut failed = status.take().unwrap_or_default();
                let mut message = match failed.error.take() {
                    Some(existing) if !existing.is_empty() => format!("{existing}; {failure}"),
                    _ => failure,
                };
                if let Some(tail) = self.log_tail(adapter) {
                    message.push_str(": ");
                    message.push_str(&tail);
                }
                failed.state = "error".to_string();
                failed.error = Some(message);
                status = Some(failed);
            }
        }
        Ok(status)
    }
}

// ---------------------------------------------------------------------------
// Live backend: Contract B (factotum)
// ---------------------------------------------------------------------------

pub struct LiveFactotumBackend {
    ctl: PathBuf,
    rpc: PathBuf,
}

impl Default for LiveFactotumBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveFactotumBackend {
    pub fn new() -> Self {
        Self { ctl: PathBuf::from("/mnt/factotum/ctl"), rpc: PathBuf::from("/mnt/factotum/rpc") }
    }

    pub fn with_paths(ctl: impl Into<PathBuf>, rpc: impl Into<PathBuf>) -> Self {
        Self { ctl: ctl.into(), rpc: rpc.into() }
    }

    fn write_ctl(&self, line: &str) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .open(&self.ctl)
            .map_err(|e| format!("factotum ctl: {e}"))?;
        file.write_all(line.as_bytes())
            .and_then(|_| file.flush())
            .map_err(|e| format!("factotum ctl: {e}"))
    }

    fn read_reply(file: &mut fs::File) -> Result<String, String> {
        let mut buf = vec![0u8; 4096];
        let n = file.read(&mut buf).map_err(|e| format!("factotum rpc: {e}"))?;
        if n == 0 {
            zeroize_vec(&mut buf);
            return Err("factotum rpc: empty reply".to_string());
        }
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        zeroize_vec(&mut buf);
        Ok(text)
    }

    fn parse_secret_reply(reply: String) -> Result<SecretString, String> {
        let mut bytes = reply.into_bytes();
        let result = match std::str::from_utf8(&bytes) {
            Ok(text) => parse_rpc_read_reply(text),
            Err(_) => Err("factotum rpc reply is not UTF-8".to_string()),
        };
        zeroize_vec(&mut bytes);
        result
    }
}

impl FactotumBackend for LiveFactotumBackend {
    fn list_saved(&mut self) -> Result<Vec<String>, String> {
        let text = read_text_file(&self.ctl).map_err(|e| format!("factotum ctl: {e}"))?;
        Ok(parse_saved_essids(&text))
    }

    fn retrieve(&mut self, essid: &str) -> Result<SecretString, String> {
        let start = format_rpc_start(essid).map_err(|e| e.to_string())?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.rpc)
            .map_err(|e| format!("factotum rpc: {e}"))?;
        file.write_all(start.as_bytes()).map_err(|e| format!("factotum rpc: {e}"))?;
        let start_reply = Self::read_reply(&mut file)?;
        parse_rpc_start_reply(&start_reply)?;
        file.write_all(format_rpc_read().as_bytes()).map_err(|e| format!("factotum rpc: {e}"))?;
        let read_reply = Self::read_reply(&mut file)?;
        Self::parse_secret_reply(read_reply)
    }

    fn store(&mut self, essid: &str, secret: &SecretString) -> Result<(), String> {
        let mut line = format_key_ctl_line(essid, secret.expose()).map_err(|e| e.to_string())?;
        let result = self.write_ctl(&line);
        zeroize_string(&mut line);
        result
    }

    fn forget(&mut self, essid: &str) -> Result<(), String> {
        let line = format_delkey_ctl_line(essid).map_err(|e| e.to_string())?;
        self.write_ctl(&line)
    }
}

// ---------------------------------------------------------------------------
// Mock backends
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectCall {
    pub adapter: String,
    pub essid: String,
    pub security: WifiSecurity,
    pub psk: Option<SecretString>,
}

impl ConnectCall {
    pub fn psk(&self) -> Option<&str> {
        self.psk.as_ref().map(SecretString::expose)
    }
}

pub struct MockNetBackend {
    pub adapters: Vec<Adapter>,
    pub networks: BTreeMap<String, Vec<ScanEntry>>,
    pub connect_calls: Vec<ConnectCall>,
    pub disconnect_calls: Vec<String>,
    pub trigger_scan_calls: Vec<String>,
    pub scan_calls: Vec<String>,
    pub list_calls: usize,
    pub fail_list_adapters: Option<String>,
    pub fail_scan: BTreeMap<String, String>,
    pub fail_trigger_scan: BTreeMap<String, String>,
    pub fail_connect: Option<String>,
    pub fail_connect_for: BTreeMap<String, String>,
    pub fail_disconnect: Option<String>,
    pub start_ip_config_calls: Vec<(String, u64)>,
    pub fail_start_ip_config: Option<String>,
    pub dhcp_status_calls: Vec<String>,
    pub dhcp_statuses: BTreeMap<String, DhcpStatus>,
    pub fail_dhcp_status: BTreeMap<String, String>,
}

impl Default for MockNetBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockNetBackend {
    pub fn new() -> Self {
        Self {
            adapters: Vec::new(),
            networks: BTreeMap::new(),
            connect_calls: Vec::new(),
            disconnect_calls: Vec::new(),
            trigger_scan_calls: Vec::new(),
            scan_calls: Vec::new(),
            list_calls: 0,
            fail_list_adapters: None,
            fail_scan: BTreeMap::new(),
            fail_trigger_scan: BTreeMap::new(),
            fail_connect: None,
            fail_connect_for: BTreeMap::new(),
            fail_disconnect: None,
            start_ip_config_calls: Vec::new(),
            fail_start_ip_config: None,
            dhcp_status_calls: Vec::new(),
            dhcp_statuses: BTreeMap::new(),
            fail_dhcp_status: BTreeMap::new(),
        }
    }

    pub fn with_adapters(adapters: Vec<Adapter>) -> Self {
        let mut mock = Self::new();
        mock.adapters = adapters;
        mock
    }

    pub fn set_networks(&mut self, adapter: &str, entries: Vec<ScanEntry>) {
        self.networks.insert(adapter.to_string(), entries);
    }

    pub fn demo() -> Self {
        let mut wired = Adapter::new("ether0", Media::Wired);
        wired.mac = "00:1b:21:3c:4d:5e".to_string();
        wired.link_up = true;
        wired.speed_mbps = Some(1000);
        wired.ipv4 = Some("10.0.0.2".to_string());
        wired.netmask = Some("255.255.255.0".to_string());
        wired.gateway = Some("10.0.0.1".to_string());
        wired.dns = vec!["10.0.0.53".to_string()];
        wired.ip_mode = IpMode::Dhcp;

        let mut wifi = Adapter::new("ether1", Media::Wireless);
        wifi.mac = "d8:3a:dd:11:22:33".to_string();
        wifi.link_up = true;
        wifi.ipv4 = Some("10.0.0.24".to_string());
        wifi.netmask = Some("255.255.255.0".to_string());
        wifi.gateway = Some("10.0.0.1".to_string());
        wifi.dns = vec!["10.0.0.53".to_string()];
        wifi.ip_mode = IpMode::Dhcp;
        wifi.rssi = Some(-56);
        wifi.channel = Some(6);
        wifi.wifi_state = Some(WifiState::Connected);
        wifi.essid = Some("r9lab".to_string());
        wifi.bssid = Some("aa:bb:cc:dd:ee:01".to_string());
        wifi.security = Some(WifiSecurity::Wpa2);

        let entries = vec![
            ScanEntry {
                essid: "r9lab".to_string(),
                bssid: "aa:bb:cc:dd:ee:01".to_string(),
                rssi: -56,
                channel: 6,
                security: WifiSecurity::Wpa2,
                connected: true,
            },
            ScanEntry {
                essid: "Cafe Net".to_string(),
                bssid: "aa:bb:cc:dd:ee:02".to_string(),
                rssi: -62,
                channel: 11,
                security: WifiSecurity::Wpa2,
                connected: false,
            },
            ScanEntry {
                essid: "guest".to_string(),
                bssid: "aa:bb:cc:dd:ee:03".to_string(),
                rssi: -70,
                channel: 1,
                security: WifiSecurity::Open,
                connected: false,
            },
            ScanEntry {
                essid: "Old AP".to_string(),
                bssid: "aa:bb:cc:dd:ee:04".to_string(),
                rssi: -82,
                channel: 3,
                security: WifiSecurity::Wpa3,
                connected: false,
            },
        ];
        let mut mock = Self::with_adapters(vec![wired, wifi]);
        mock.set_networks("ether1", entries);
        mock
    }

    fn adapter_mut(&mut self, adapter: &str) -> Option<&mut Adapter> {
        self.adapters.iter_mut().find(|a| a.name == adapter)
    }

    fn mark_networks(&mut self, adapter: &str, connected_essid: Option<&str>) {
        if let Some(entries) = self.networks.get_mut(adapter) {
            for entry in entries {
                entry.connected = connected_essid == Some(entry.essid.as_str());
            }
        }
    }
}

impl NetBackend for MockNetBackend {
    fn list_adapters(&mut self) -> Result<Vec<Adapter>, String> {
        self.list_calls += 1;
        if let Some(error) = &self.fail_list_adapters {
            return Err(error.clone());
        }
        Ok(self.adapters.clone())
    }

    fn scan_wifi(&mut self, adapter: &str) -> Result<Vec<ScanEntry>, String> {
        self.scan_calls.push(adapter.to_string());
        if let Some(error) = self.fail_scan.get(adapter) {
            return Err(error.clone());
        }
        Ok(self.networks.get(adapter).cloned().unwrap_or_default())
    }

    fn trigger_scan(&mut self, adapter: &str) -> Result<(), String> {
        self.trigger_scan_calls.push(adapter.to_string());
        if let Some(error) = self.fail_trigger_scan.get(adapter) {
            return Err(error.clone());
        }
        Ok(())
    }

    fn connect_wifi(
        &mut self,
        adapter: &str,
        essid: &str,
        security: WifiSecurity,
        psk: Option<&SecretString>,
    ) -> Result<(), String> {
        self.connect_calls.push(ConnectCall {
            adapter: adapter.to_string(),
            essid: essid.to_string(),
            security,
            psk: psk.cloned(),
        });
        if let Some(error) =
            self.fail_connect_for.get(essid).cloned().or_else(|| self.fail_connect.clone())
        {
            if let Some(adapter_state) = self.adapter_mut(adapter) {
                adapter_state.link_up = false;
                adapter_state.essid = None;
                adapter_state.bssid = None;
                adapter_state.wifi_state = Some(WifiState::Disconnected);
                adapter_state.rssi = None;
                adapter_state.channel = None;
            }
            self.mark_networks(adapter, None);
            return Err(error);
        }
        let network = self
            .networks
            .get(adapter)
            .and_then(|entries| entries.iter().find(|e| e.essid == essid).cloned());
        let Some(adapter_state) = self.adapter_mut(adapter) else {
            return Err(format!("no such interface {adapter}"));
        };
        adapter_state.link_up = true;
        adapter_state.essid = Some(essid.to_string());
        adapter_state.security = Some(security);
        adapter_state.wifi_state = Some(WifiState::Connected);
        if let Some(network) = &network {
            adapter_state.bssid = Some(network.bssid.clone());
            adapter_state.rssi = Some(network.rssi);
            adapter_state.channel = Some(network.channel);
        }
        self.mark_networks(adapter, Some(essid));
        Ok(())
    }

    fn disconnect_wifi(&mut self, adapter: &str) -> Result<(), String> {
        self.disconnect_calls.push(adapter.to_string());
        if let Some(error) = &self.fail_disconnect {
            return Err(error.clone());
        }
        let Some(adapter_state) = self.adapter_mut(adapter) else {
            return Err(format!("no such interface {adapter}"));
        };
        adapter_state.link_up = false;
        adapter_state.essid = None;
        adapter_state.bssid = None;
        adapter_state.security = None;
        adapter_state.wifi_state = Some(WifiState::Disconnected);
        adapter_state.rssi = None;
        adapter_state.channel = None;
        self.mark_networks(adapter, None);
        Ok(())
    }

    fn start_ip_config(&mut self, adapter: &str, generation: u64) -> Result<(), String> {
        self.start_ip_config_calls.push((adapter.to_string(), generation));
        if let Some(error) = &self.fail_start_ip_config {
            return Err(error.clone());
        }
        if !self.adapters.iter().any(|a| a.name == adapter) {
            return Err(format!("no such interface {adapter}"));
        }
        Ok(())
    }

    fn dhcp_status(&mut self, adapter: &str) -> Result<Option<DhcpStatus>, String> {
        self.dhcp_status_calls.push(adapter.to_string());
        if let Some(error) = self.fail_dhcp_status.get(adapter) {
            return Err(error.clone());
        }
        Ok(self.dhcp_statuses.get(adapter).cloned())
    }
}

pub struct MockFactotumBackend {
    pub saved: BTreeMap<String, SecretString>,
    pub list_calls: usize,
    pub retrieve_calls: Vec<String>,
    pub store_calls: Vec<String>,
    pub forget_calls: Vec<String>,
    pub fail_list: Option<String>,
    pub fail_retrieve: Option<String>,
    pub fail_store: Option<String>,
    pub fail_forget: Option<String>,
}

impl Default for MockFactotumBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockFactotumBackend {
    pub fn new() -> Self {
        Self {
            saved: BTreeMap::new(),
            list_calls: 0,
            retrieve_calls: Vec::new(),
            store_calls: Vec::new(),
            forget_calls: Vec::new(),
            fail_list: None,
            fail_retrieve: None,
            fail_store: None,
            fail_forget: None,
        }
    }

    pub fn save_credential(&mut self, essid: &str, secret: &str) {
        self.saved.insert(essid.to_string(), SecretString::new(secret));
    }

    pub fn saved_essids(&self) -> Vec<String> {
        self.saved.keys().cloned().collect()
    }

    pub fn secret_for(&self, essid: &str) -> Option<&str> {
        self.saved.get(essid).map(SecretString::expose)
    }
}

impl FactotumBackend for MockFactotumBackend {
    fn list_saved(&mut self) -> Result<Vec<String>, String> {
        self.list_calls += 1;
        if let Some(error) = &self.fail_list {
            return Err(error.clone());
        }
        Ok(self.saved.keys().cloned().collect())
    }

    fn retrieve(&mut self, essid: &str) -> Result<SecretString, String> {
        self.retrieve_calls.push(essid.to_string());
        if let Some(error) = &self.fail_retrieve {
            return Err(error.clone());
        }
        self.saved.get(essid).cloned().ok_or_else(|| "factotum: key not found".to_string())
    }

    fn store(&mut self, essid: &str, secret: &SecretString) -> Result<(), String> {
        self.store_calls.push(essid.to_string());
        if let Some(error) = &self.fail_store {
            return Err(error.clone());
        }
        validate_wifi_credential_value(essid, "essid").map_err(|e| e.to_string())?;
        validate_wifi_credential_value(secret.expose(), "password").map_err(|e| e.to_string())?;
        self.saved.insert(essid.to_string(), secret.clone());
        Ok(())
    }

    fn forget(&mut self, essid: &str) -> Result<(), String> {
        self.forget_calls.push(essid.to_string());
        if let Some(error) = &self.fail_forget {
            return Err(error.clone());
        }
        if self.saved.remove(essid).is_some() {
            Ok(())
        } else {
            Err("found no keys to delete".to_string())
        }
    }
}
