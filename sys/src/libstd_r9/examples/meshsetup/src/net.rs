//! CPU endpoint detection: the Pi's current wireless IPv4, with overrides.

#![forbid(unsafe_code)]

use std::fs;
use std::net::Ipv4Addr;
use std::path::PathBuf;

use crate::fsutil::root_path;

/// A read-only view of the system's network files, injectable in host tests.
pub trait FsView {
    fn read(&self, path: &str) -> Result<String, String>;
    fn list_dir(&self, path: &str) -> Result<Vec<String>, String>;
}

/// Reads absolute paths under an optional staging root.
pub struct RootFs {
    pub root: PathBuf,
}

impl RootFs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl FsView for RootFs {
    fn read(&self, path: &str) -> Result<String, String> {
        let full = root_path(&self.root, path);
        fs::read_to_string(&full).map_err(|e| format!("{}: {e}", full.display()))
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, String> {
        let full = root_path(&self.root, path);
        let entries = fs::read_dir(&full).map_err(|e| format!("{}: {e}", full.display()))?;
        let mut names = Vec::new();
        for entry in entries.flatten() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NicChoice {
    Auto,
    Wireless,
    Wired,
    Named(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectedEndpoint {
    pub address: String,
    pub port: u16,
    pub nic: Option<String>,
    pub wireless: bool,
}

impl DetectedEndpoint {
    pub fn dial(&self) -> String {
        format!("tcp!{}!{}", self.address, self.port)
    }
}

#[derive(Clone, Debug)]
struct Adapter {
    name: String,
    wireless: bool,
    link_up: Option<bool>,
    ipv4: Option<String>,
}

fn valid_ipv4(text: &str) -> Option<String> {
    let ip: Ipv4 = text.trim().parse::<Ipv4Addr>().ok()?;
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() || ip.is_loopback() {
        return None;
    }
    Some(ip.to_string())
}

type Ipv4 = Ipv4Addr;

fn parse_bool_flag(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "up" | "connected" | "bound" | "renewing" | "rebinding" => {
            Some(true)
        }
        "0" | "false" | "no" | "down" | "disconnected" | "error" | "failed" => Some(false),
        _ => None,
    }
}

fn parse_ipconfig_status(text: &str, adapter: &str) -> Option<String> {
    let mut iface = None;
    let mut state = String::new();
    let mut ip = None;
    let mut error = false;
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once('=') else { continue };
        let value = value.trim();
        match key.trim() {
            "iface" if !value.is_empty() => iface = Some(value.to_string()),
            "state" if !value.is_empty() => state = value.to_ascii_lowercase(),
            "ip" if !value.is_empty() => ip = Some(value.to_string()),
            "error" if !value.is_empty() => error = true,
            _ => {}
        }
    }
    if error {
        return None;
    }
    if let Some(iface) = iface {
        let base = iface.rsplit('/').next().unwrap_or(&iface);
        if !base.is_empty() && base != adapter {
            return None;
        }
    }
    if !matches!(state.as_str(), "bound" | "renewing" | "rebinding") {
        return None;
    }
    ip.as_deref().and_then(valid_ipv4)
}

fn parse_ipifc_status(text: &str, adapter: &str) -> Option<String> {
    let mut device = None;
    let mut ip = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("device ") {
            let mut fields = rest.split_whitespace();
            if let Some(first) = fields.next()
                && first != "maxtu"
            {
                device = Some(first.to_string());
            }
            continue;
        }
        if line.starts_with('\t') || line.starts_with(' ') {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() >= 3 && ip.is_none() {
                ip = valid_ipv4(fields[0]);
            }
        }
    }
    let device = device?;
    let base = device.rsplit('/').next().unwrap_or(&device);
    if base != adapter {
        return None;
    }
    ip
}

fn parse_ndb_ipv4(text: &str, adapter: &str) -> Option<String> {
    let net = format!("/net/{adapter}");
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut ip = None;
        let mut mentions = false;
        for word in trimmed.split_whitespace() {
            if let Some((key, value)) = word.split_once('=') {
                if key == "ip" {
                    ip = valid_ipv4(value);
                }
                if matches!(key, "net" | "dev" | "iface" | "device")
                    && (value == adapter || value == net)
                {
                    mentions = true;
                }
            }
            if word == adapter || word == net {
                mentions = true;
            }
        }
        if mentions && let Some(ip) = ip {
            return Some(ip);
        }
    }
    None
}

fn ifstats_link(fs: &dyn FsView, adapter: &str) -> Option<bool> {
    let stats = fs.read(&format!("/net/{adapter}/ifstats")).ok()?;
    for line in stats.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        if key.trim() == "link" {
            return parse_bool_flag(value);
        }
    }
    None
}

fn is_wireless(fs: &dyn FsView, adapter: &str) -> bool {
    if let Ok(media) = fs.read(&format!("/net/{adapter}/media")) {
        let media = media.trim().to_ascii_lowercase();
        if media.contains("wireless") || media.contains("wifi") {
            return true;
        }
        if media.contains("wired") {
            return false;
        }
    }
    fs.read(&format!("/net/{adapter}/wifistatus")).is_ok()
}

fn adapter_ipv4(fs: &dyn FsView, adapter: &str) -> Option<String> {
    if let Ok(status) = fs.read(&format!("/tmp/ipconfig-{adapter}.status"))
        && let Some(ip) = parse_ipconfig_status(&status, adapter)
    {
        return Some(ip);
    }
    for conv in 0..32u32 {
        let path = format!("/net/ipifc/{conv}/status");
        if let Ok(status) = fs.read(&path)
            && let Some(ip) = parse_ipifc_status(&status, adapter)
        {
            return Some(ip);
        }
    }
    fs.read("/net/ndb").ok().and_then(|text| parse_ndb_ipv4(&text, adapter))
}

fn adapter_names(fs: &dyn FsView) -> Vec<String> {
    let mut names: Vec<String> = fs
        .list_dir("/net")
        .unwrap_or_default()
        .into_iter()
        .filter(|name| name.starts_with("ether"))
        .collect();
    if names.is_empty() {
        for index in 0..8 {
            names.push(format!("ether{index}"));
        }
    }
    names.sort();
    names.dedup();
    names
}

fn adapters(fs: &dyn FsView) -> Vec<Adapter> {
    let mut out = Vec::new();
    for name in adapter_names(fs) {
        let has_media = fs.read(&format!("/net/{name}/media")).is_ok();
        let has_wifi = fs.read(&format!("/net/{name}/wifistatus")).is_ok();
        let ipv4 = adapter_ipv4(fs, &name);
        if ipv4.is_none() && !has_media && !has_wifi {
            continue;
        }
        let wireless = is_wireless(fs, &name);
        let link_up = ifstats_link(fs, &name);
        out.push(Adapter { name, wireless, link_up, ipv4 });
    }
    out
}

fn validate_port(port: u16) -> Result<u16, String> {
    if port == 0 {
        return Err("port must be in 1..=65535".to_string());
    }
    Ok(port)
}

/// Select the CPU endpoint from a network filesystem view.
pub fn detect_endpoint(
    fs: &dyn FsView,
    choice: &NicChoice,
    address_override: Option<&str>,
    port: u16,
) -> Result<DetectedEndpoint, String> {
    let port = validate_port(port)?;
    let adapters = adapters(fs);
    if let Some(address) = address_override {
        let address =
            valid_ipv4(address).ok_or_else(|| format!("invalid IPv4 address: {address}"))?;
        let (nic, wireless) = match choice {
            NicChoice::Named(name) => (Some(name.clone()), false),
            _ => {
                let matched = adapters.iter().find(|a| a.ipv4.as_deref() == Some(address.as_str()));
                match matched {
                    Some(a) => (Some(a.name.clone()), a.wireless),
                    None => (None, false),
                }
            }
        };
        return Ok(DetectedEndpoint { address, port, nic, wireless });
    }
    let pick = |candidates: Vec<&Adapter>, what: &str| -> Result<DetectedEndpoint, String> {
        let candidate = candidates
            .iter()
            .find(|a| a.ipv4.is_some() && a.link_up != Some(false))
            .or_else(|| candidates.iter().find(|a| a.ipv4.is_some()))
            .ok_or_else(|| format!("no {what} interface with an IPv4 address (use --address)"))?;
        Ok(DetectedEndpoint {
            address: candidate.ipv4.clone().expect("filtered"),
            port,
            nic: Some(candidate.name.clone()),
            wireless: candidate.wireless,
        })
    };
    match choice {
        NicChoice::Auto => {
            let wireless: Vec<&Adapter> = adapters.iter().filter(|a| a.wireless).collect();
            if wireless.iter().any(|a| a.ipv4.is_some()) {
                return pick(wireless, "wireless");
            }
            let wired: Vec<&Adapter> = adapters.iter().filter(|a| !a.wireless).collect();
            pick(wired, "wired")
        }
        NicChoice::Wireless => {
            let candidates: Vec<&Adapter> = adapters.iter().filter(|a| a.wireless).collect();
            pick(candidates, "wireless")
        }
        NicChoice::Wired => {
            let candidates: Vec<&Adapter> = adapters.iter().filter(|a| !a.wireless).collect();
            pick(candidates, "wired")
        }
        NicChoice::Named(name) => {
            let adapter = adapters
                .iter()
                .find(|a| &a.name == name)
                .ok_or_else(|| format!("interface {name} not found"))?;
            let address = adapter
                .ipv4
                .clone()
                .ok_or_else(|| format!("interface {name} has no IPv4 address"))?;
            Ok(DetectedEndpoint {
                address,
                port,
                nic: Some(adapter.name.clone()),
                wireless: adapter.wireless,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct FakeFs(BTreeMap<String, String>);

    impl FsView for FakeFs {
        fn read(&self, path: &str) -> Result<String, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("{path}: missing"))
        }
        fn list_dir(&self, path: &str) -> Result<Vec<String>, String> {
            if path != "/net" {
                return Err("no dir".into());
            }
            let mut names: Vec<String> = self
                .0
                .keys()
                .filter_map(|k| k.strip_prefix("/net/"))
                .filter_map(|rest| rest.split('/').next())
                .map(str::to_string)
                .collect();
            names.sort();
            names.dedup();
            Ok(names)
        }
    }

    fn fake() -> FakeFs {
        let mut map = BTreeMap::new();
        map.insert("/net/ether0/media".into(), "wired\n".into());
        map.insert("/net/ether0/ifstats".into(), "link: 1\nlinkgen: 1\n".into());
        map.insert(
            "/tmp/ipconfig-ether0.status".into(),
            "iface=ether0\nstate=bound\nip=192.168.1.10\nmask=255.255.255.0\ngateway=192.168.1.1\n"
                .into(),
        );
        map.insert("/net/ether1/media".into(), "wireless\n".into());
        map.insert("/net/ether1/ifstats".into(), "link: 1\nlinkgen: 2\n".into());
        map.insert(
            "/tmp/ipconfig-ether1.status".into(),
            "iface=/net/ether1\nstate=bound\nip=10.0.0.24\nmask=255.255.255.0\n".into(),
        );
        FakeFs(map)
    }

    #[test]
    fn auto_prefers_wireless_ipv4() {
        let fs = fake();
        let ep = detect_endpoint(&fs, &NicChoice::Auto, None, 17010).unwrap();
        assert_eq!(ep.address, "10.0.0.24");
        assert_eq!(ep.nic.as_deref(), Some("ether1"));
        assert!(ep.wireless);
        assert_eq!(ep.dial(), "tcp!10.0.0.24!17010");
        let wired = detect_endpoint(&fs, &NicChoice::Wired, None, 17010).unwrap();
        assert_eq!(wired.address, "192.168.1.10");
        assert_eq!(wired.nic.as_deref(), Some("ether0"));
        let named = detect_endpoint(&fs, &NicChoice::Named("ether0".into()), None, 17010).unwrap();
        assert_eq!(named.address, "192.168.1.10");
    }

    #[test]
    fn explicit_address_and_wireless_fallback() {
        let mut fs = fake();
        let ep = detect_endpoint(&fs, &NicChoice::Auto, Some("203.0.113.5"), 17010).unwrap();
        assert_eq!(ep.address, "203.0.113.5");
        assert_eq!(ep.dial(), "tcp!203.0.113.5!17010");
        assert!(detect_endpoint(&fs, &NicChoice::Auto, Some("not-an-ip"), 17010).is_err());
        assert!(detect_endpoint(&fs, &NicChoice::Auto, None, 0).is_err());
        fs.0.remove("/tmp/ipconfig-ether1.status");
        // The wireless interface is still discoverable through ipifc.
        fs.0.insert(
            "/net/ipifc/2/status".into(),
            "device /net/ether1 mtu 1500\n\t10.0.0.24 255.255.255.0 10.0.0.1 1 0\n".into(),
        );
        let ep = detect_endpoint(&fs, &NicChoice::Wireless, None, 17010).unwrap();
        assert_eq!(ep.address, "10.0.0.24");
    }
}
