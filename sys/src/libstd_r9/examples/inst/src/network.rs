#![forbid(unsafe_code)]

//! Installer networking model, host-testable backend trait, live `/net` and
//! `/mnt/factotum` implementation, and staged connectivity checks.
//!
//! The pure configuration types are directly compatible with
//! `r9_nixcfg::schema::NetworkInterfaceSpec`; Wi-Fi credentials live in
//! masked, zeroized memory and are never emitted into Nix, logs, URLs or
//! process arguments.  The live backend reuses netmgr's wire formats,
//! `/net` parsers, wifictl/factotum paths and `ipconfig` lifecycle.
//!
//! Seam for the wizard model:
//!
//! * [`NetworkConfig`] carries `interfaces: BTreeMap<String,
//!   r9_nixcfg::schema::NetworkInterfaceSpec>` (name -> `mac`, `ipv4`
//!   [`r9_nixcfg::schema::Ipv4Config`], `ipv6_link_local`, `mesh_role`),
//!   `nameservers: Vec<String>`, `route_precedence: RoutePrecedence`, and
//!   `wifi: BTreeMap<String, WifiSettings>`.  [`NetworkConfig::nix_view`] and
//!   [`NetworkConfig::apply_to_node_spec`] project only the Nix-visible fields
//!   (`interfaces`, `nameservers`, `dhcp_enable`, `ipv6_slaac`) and never
//!   Wi-Fi secrets.
//! * Defaults: [`NetworkConfig::add_dhcp_interface`] selects DHCPv4 and
//!   per-NIC IPv6 SLAAC/RA (`ipv6_link_local = true`); there is no stateful
//!   DHCPv6 mode.  Static IPv4/gateway uses [`NetworkConfig::set_static_v4`];
//!   DNS is [`NetworkConfig::set_nameservers`].
//! * [`apply_network`] validates and applies the plan in
//!   [`NetworkConfig::route_order`] order (default wired-first, deterministic
//!   by interface name).  Wireless must associate before IP configuration;
//!   unassociated/down interfaces are reported pending instead of starting
//!   DHCP.  [`apply_wifi`] stores the factotum credential and writes wifictl.
//! * [`check_connectivity`] returns a [`ConnectivityReport`] with explicit
//!   per-interface `link`, `association`, `address` and `gateway` stages plus
//!   DNS and selected package-source stages; `ready` is true only when the
//!   preferred interface and requested stages all succeed.
//! * [`LiveNetwork`] is configurable via [`LiveNetwork::with_net_root`],
//!   [`LiveNetwork::with_factotum_paths`] / [`LiveNetwork::with_paths`], and
//!   [`LiveNetwork::with_ipconfig`].  It starts no listeners and delegates to
//!   the existing `ipconfig -L` lifecycle, wifictl and factotum ctl formats.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub use netmgr::backend::DhcpStatus;
use netmgr::backend::{
    FactotumBackend as _, LiveFactotumBackend, LiveNetBackend, NetBackend as _,
    parse_ipconfig_status, parse_iproute,
};
pub use netmgr::model::Media;
pub use netmgr::secret::SecretString;
pub use netmgr::wire::ScanEntry as WifiNetwork;
pub use netmgr::{IpMode, WifiSecurity, WifiState};
use r9_nixcfg::schema::{Ipv4Config, NetworkInterfaceSpec, NodeSpec};

use crate::remote_pkg::{PackageSource, probe_source};

pub const MAX_INSTALLER_INTERFACES: u8 = 4;
pub const DEFAULT_MESH_ROLE: &str = "internal";
pub const MESH_ROLES: &[&str] = &["internal", "storage", "display", "public-dmz"];

// ---------------------------------------------------------------------------
// Wi-Fi credentials and pure configuration model
// ---------------------------------------------------------------------------

/// One Wi-Fi network selection plus an optional secret held in masked,
/// zeroized memory.  `Debug` never prints the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct WifiSettings {
    pub ssid: String,
    pub security: WifiSecurity,
    pub password: Option<SecretString>,
}

impl fmt::Debug for WifiSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WifiSettings")
            .field("ssid", &self.ssid)
            .field("security", &self.security)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .finish()
    }
}

impl WifiSettings {
    pub fn new(
        ssid: impl Into<String>,
        security: WifiSecurity,
        password: Option<&str>,
    ) -> Result<Self, String> {
        let settings =
            Self { ssid: ssid.into(), security, password: password.map(SecretString::new) };
        settings.validate()?;
        Ok(settings)
    }

    pub fn open(ssid: impl Into<String>) -> Result<Self, String> {
        Self::new(ssid, WifiSecurity::Open, None)
    }

    pub fn wpa2(ssid: impl Into<String>, password: &str) -> Result<Self, String> {
        Self::new(ssid, WifiSecurity::Wpa2, Some(password))
    }

    pub fn wpa3(ssid: impl Into<String>, password: &str) -> Result<Self, String> {
        Self::new(ssid, WifiSecurity::Wpa3, Some(password))
    }

    pub fn validate(&self) -> Result<(), String> {
        netmgr::wire::validate_wifi_credential_value(&self.ssid, "ssid")
            .map_err(|error| format!("wifi: {error}"))?;
        match (self.security, self.password.as_ref()) {
            (WifiSecurity::Open, None) => Ok(()),
            (WifiSecurity::Open, Some(_)) => {
                Err("wifi: open network must not carry a password".to_owned())
            }
            (_, None) => Err(format!("wifi: secured network '{}' requires a password", self.ssid)),
            (_, Some(secret)) => {
                if secret.is_empty() {
                    return Err(format!(
                        "wifi: secured network '{}' has an empty password",
                        self.ssid
                    ));
                }
                netmgr::wire::validate_wifi_credential_value(secret.expose(), "password")
                    .map_err(|error| format!("wifi '{}': {error}", self.ssid))
            }
        }
    }

    pub fn masked_password(&self) -> Option<String> {
        self.password.as_ref().map(SecretString::masked)
    }
}

/// Deterministic route precedence across wired and wireless interfaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RoutePrecedence {
    #[default]
    WiredFirst,
    WirelessFirst,
    /// Explicit interface order; unlisted interfaces follow deterministically.
    Explicit(Vec<String>),
}

/// The installer's pure network configuration seam.
///
/// `interfaces` is directly assignable to `NodeSpec::interfaces`.
/// `nameservers` maps to `NodeSpec::nameservers`.  `wifi` carries secrets and
/// is deliberately not part of [`NetworkNixView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkConfig {
    pub interfaces: BTreeMap<String, NetworkInterfaceSpec>,
    pub nameservers: Vec<String>,
    pub route_precedence: RoutePrecedence,
    pub media: BTreeMap<String, Media>,
    pub wifi: BTreeMap<String, WifiSettings>,
    pub ipv6_slaac: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkConfig {
    pub fn new() -> Self {
        Self {
            interfaces: BTreeMap::new(),
            nameservers: Vec::new(),
            route_precedence: RoutePrecedence::WiredFirst,
            media: BTreeMap::new(),
            wifi: BTreeMap::new(),
            ipv6_slaac: true,
        }
    }

    /// Adds an interface with DHCPv4 and per-NIC IPv6 SLAAC/RA enabled.
    pub fn add_interface(
        &mut self,
        name: impl Into<String>,
        mac: Option<String>,
        media: Media,
        mesh_role: impl Into<String>,
    ) -> Result<(), String> {
        let name = name.into();
        let norm_mac = match mac {
            Some(mac) => Some(validate_mac(&mac)?),
            None => None,
        };
        validate_interface_name(&name)?;
        let mesh_role = mesh_role.into();
        validate_mesh_role(&mesh_role)?;
        self.interfaces.insert(
            name.clone(),
            NetworkInterfaceSpec {
                mac: norm_mac,
                ipv4: Ipv4Config::Mode("dhcp".to_owned()),
                ipv6_link_local: true,
                mesh_role,
            },
        );
        self.media.insert(name, media);
        Ok(())
    }

    pub fn add_dhcp_interface(
        &mut self,
        name: impl Into<String>,
        mac: Option<String>,
        media: Media,
    ) -> Result<(), String> {
        self.add_interface(name, mac, media, DEFAULT_MESH_ROLE)
    }

    pub fn set_ipv4(&mut self, name: &str, ipv4: Ipv4Config) -> Result<(), String> {
        validate_ipv4(&ipv4)?;
        let iface =
            self.interfaces.get_mut(name).ok_or_else(|| format!("unknown interface '{name}'"))?;
        iface.ipv4 = ipv4;
        Ok(())
    }

    pub fn set_static_v4(
        &mut self,
        name: &str,
        address_cidr: &str,
        gateway: Option<&str>,
    ) -> Result<(), String> {
        let cidr = validate_static_cidr(address_cidr)?;
        let gateway = match gateway {
            Some(gateway) => Some(validate_ipv4_addr(gateway, "gateway")?),
            None => None,
        };
        self.set_ipv4(name, Ipv4Config::Cidr { address: cidr, gateway })
    }

    pub fn set_ipv6_link_local(&mut self, name: &str, enabled: bool) -> Result<(), String> {
        let iface =
            self.interfaces.get_mut(name).ok_or_else(|| format!("unknown interface '{name}'"))?;
        iface.ipv6_link_local = enabled;
        Ok(())
    }

    pub fn set_mesh_role(&mut self, name: &str, role: &str) -> Result<(), String> {
        validate_mesh_role(role)?;
        let iface =
            self.interfaces.get_mut(name).ok_or_else(|| format!("unknown interface '{name}'"))?;
        iface.mesh_role = role.to_owned();
        Ok(())
    }

    pub fn set_wifi(&mut self, interface: &str, settings: WifiSettings) -> Result<(), String> {
        if !self.interfaces.contains_key(interface) {
            return Err(format!("unknown interface '{interface}'"));
        }
        if !self.is_wireless(interface) {
            return Err(format!("interface '{interface}' is not wireless"));
        }
        settings.validate()?;
        self.wifi.insert(interface.to_owned(), settings);
        Ok(())
    }

    pub fn clear_wifi(&mut self, interface: &str) {
        self.wifi.remove(interface);
    }

    pub fn set_nameservers(&mut self, servers: Vec<String>) -> Result<(), String> {
        for server in &servers {
            server.parse::<IpAddr>().map_err(|_| format!("invalid DNS nameserver '{server}'"))?;
        }
        self.nameservers = servers;
        Ok(())
    }

    pub fn set_route_precedence(&mut self, precedence: RoutePrecedence) {
        self.route_precedence = precedence;
    }

    pub fn is_wireless(&self, name: &str) -> bool {
        match self.media.get(name) {
            Some(Media::Wireless) => true,
            Some(Media::Wired) => false,
            None => self.wifi.contains_key(name),
        }
    }

    /// Deterministic apply order and preferred-route order.
    pub fn route_order(&self) -> Vec<String> {
        let mut wired: Vec<String> =
            self.interfaces.keys().filter(|name| !self.is_wireless(name)).cloned().collect();
        let mut wireless: Vec<String> =
            self.interfaces.keys().filter(|name| self.is_wireless(name)).cloned().collect();
        wired.sort();
        wireless.sort();
        let default_order = || wired.iter().chain(wireless.iter()).cloned().collect::<Vec<_>>();
        match &self.route_precedence {
            RoutePrecedence::WiredFirst => default_order(),
            RoutePrecedence::WirelessFirst => {
                wireless.iter().chain(wired.iter()).cloned().collect()
            }
            RoutePrecedence::Explicit(list) => {
                let mut out = Vec::new();
                for name in list {
                    if self.interfaces.contains_key(name) && !out.contains(name) {
                        out.push(name.clone());
                    }
                }
                for name in default_order() {
                    if !out.contains(&name) {
                        out.push(name);
                    }
                }
                out
            }
        }
    }

    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        for (name, spec) in &self.interfaces {
            if let Err(error) = validate_interface_name(name) {
                errors.push(error);
            }
            if let Some(mac) = &spec.mac
                && let Err(error) = validate_mac(mac)
            {
                errors.push(format!("interface '{name}': {error}"));
            }
            if let Err(error) = validate_ipv4(&spec.ipv4) {
                errors.push(format!("interface '{name}': {error}"));
            }
            if !MESH_ROLES.contains(&spec.mesh_role.as_str()) {
                errors.push(format!("interface '{name}': invalid meshRole '{}'", spec.mesh_role));
            }
        }
        for name in self.media.keys() {
            if !self.interfaces.contains_key(name) {
                errors.push(format!("media entry for unknown interface '{name}'"));
            }
        }
        for (name, settings) in &self.wifi {
            match self.interfaces.get(name) {
                None => errors.push(format!("wifi entry for unknown interface '{name}'")),
                Some(_) if !self.is_wireless(name) => {
                    errors.push(format!("wifi entry for wired interface '{name}'"));
                }
                Some(_) => {
                    if let Err(error) = settings.validate() {
                        errors.push(format!("interface '{name}': {error}"));
                    }
                }
            }
        }
        for server in &self.nameservers {
            if server.parse::<IpAddr>().is_err() {
                errors.push(format!("invalid DNS nameserver '{server}'"));
            }
        }
        if let RoutePrecedence::Explicit(list) = &self.route_precedence {
            let mut seen = std::collections::BTreeSet::new();
            for name in list {
                if !self.interfaces.contains_key(name) {
                    errors.push(format!("route precedence names unknown interface '{name}'"));
                }
                if !seen.insert(name.clone()) {
                    errors.push(format!("route precedence repeats interface '{name}'"));
                }
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub fn validate_string(&self) -> Result<(), String> {
        self.validate().map_err(|errors| errors.join("; "))
    }

    pub fn media_for(&self, name: &str) -> Media {
        match self.media.get(name) {
            Some(media) => *media,
            None if self.wifi.contains_key(name) => Media::Wireless,
            None => Media::Wired,
        }
    }

    /// Nix-ready projection: interfaces and nameservers only, never Wi-Fi
    /// secrets or credential material.
    pub fn nix_view(&self) -> NetworkNixView {
        NetworkNixView {
            interfaces: self.interfaces.clone(),
            nameservers: self.nameservers.clone(),
            dhcp_enable: self
                .interfaces
                .values()
                .any(|iface| matches!(&iface.ipv4, Ipv4Config::Mode(mode) if mode == "dhcp")),
            ipv6_slaac: self.ipv6_slaac,
        }
    }

    /// Copies the Nix-visible fields into an evaluated/emitted `NodeSpec`.
    pub fn apply_to_node_spec(&self, spec: &mut NodeSpec) -> Result<(), String> {
        self.validate_string()?;
        let view = self.nix_view();
        spec.interfaces = view.interfaces;
        spec.nameservers = view.nameservers;
        spec.dhcp_enable = view.dhcp_enable;
        spec.ipv6_slaac = view.ipv6_slaac;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkNixView {
    pub interfaces: BTreeMap<String, NetworkInterfaceSpec>,
    pub nameservers: Vec<String>,
    pub dhcp_enable: bool,
    pub ipv6_slaac: bool,
}

fn validate_interface_name(name: &str) -> Result<(), String> {
    let Some(index_text) = name.strip_prefix("ether") else {
        return Err(format!("interface '{name}' is not a canonical etherN name"));
    };
    let Ok(index) = index_text.parse::<u8>() else {
        return Err(format!("interface '{name}' is not a canonical etherN name"));
    };
    if index >= MAX_INSTALLER_INTERFACES || name != format!("ether{index}") {
        return Err(format!(
            "interface '{name}' is outside the supported ether0..ether{} set",
            MAX_INSTALLER_INTERFACES - 1
        ));
    }
    Ok(())
}

fn validate_mesh_role(role: &str) -> Result<(), String> {
    if MESH_ROLES.contains(&role) {
        Ok(())
    } else {
        Err(format!("invalid meshRole '{role}' (expected one of {})", MESH_ROLES.join(", ")))
    }
}

fn validate_mac(text: &str) -> Result<String, String> {
    let raw = text.trim().to_ascii_lowercase();
    let normalized = if raw.len() == 12 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(17);
        for (index, pair) in raw.as_bytes().chunks_exact(2).enumerate() {
            if index > 0 {
                out.push(':');
            }
            out.push(pair[0] as char);
            out.push(pair[1] as char);
        }
        out
    } else {
        raw
    };
    let parts: Vec<&str> = normalized.split(':').collect();
    if parts.len() != 6
        || parts.iter().any(|part| part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(format!("invalid MAC address '{text}'"));
    }
    Ok(normalized)
}

fn validate_ipv4_addr(text: &str, what: &str) -> Result<String, String> {
    let addr: Ipv4Addr =
        text.trim().parse().map_err(|_| format!("invalid IPv4 {what} '{text}'"))?;
    Ok(addr.to_string())
}

fn validate_static_cidr(text: &str) -> Result<String, String> {
    let text = text.trim();
    let (addr_text, prefix_text) = text
        .split_once('/')
        .ok_or_else(|| format!("static IPv4 address '{text}' must be CIDR (a.b.c.d/len)"))?;
    let addr = validate_ipv4_addr(addr_text, "address")?;
    let prefix: u8 =
        prefix_text.parse().map_err(|_| format!("invalid IPv4 prefix length '{prefix_text}'"))?;
    if prefix > 32 {
        return Err(format!("invalid IPv4 prefix length '{prefix_text}'"));
    }
    Ok(format!("{addr}/{prefix}"))
}

fn validate_ipv4(config: &Ipv4Config) -> Result<(), String> {
    match config {
        Ipv4Config::Mode(mode) if mode == "dhcp" || mode == "none" => Ok(()),
        Ipv4Config::Mode(mode) => {
            Err(format!("invalid IPv4 mode '{mode}' (expected 'dhcp' or 'none')"))
        }
        Ipv4Config::Cidr { address, gateway } => {
            validate_static_cidr(address)?;
            if let Some(gateway) = gateway {
                validate_ipv4_addr(gateway, "gateway")?;
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Interface status and backend trait
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceStatus {
    pub name: String,
    pub media: Media,
    pub mac: String,
    pub link_up: bool,
    pub associated: bool,
    pub wifi_state: Option<WifiState>,
    pub essid: Option<String>,
    pub bssid: Option<String>,
    pub security: Option<WifiSecurity>,
    pub rssi: Option<i32>,
    pub channel: Option<u32>,
    pub ipv4: Option<String>,
    pub netmask: Option<String>,
    pub ipv6: Option<String>,
    pub gateway: Option<String>,
    pub dns: Vec<String>,
    pub ip_mode: IpMode,
    pub dhcp: Option<DhcpStatus>,
    pub error: Option<String>,
}

impl InterfaceStatus {
    pub fn from_adapter(adapter: &netmgr::Adapter) -> Self {
        let associated = match adapter.media {
            Media::Wired => adapter.link_up,
            Media::Wireless => adapter.link_up && adapter.wifi_state == Some(WifiState::Connected),
        };
        Self {
            name: adapter.name.clone(),
            media: adapter.media,
            mac: adapter.mac.clone(),
            link_up: adapter.link_up,
            associated,
            wifi_state: adapter.wifi_state,
            essid: adapter.essid.clone(),
            bssid: adapter.bssid.clone(),
            security: adapter.security,
            rssi: adapter.rssi,
            channel: adapter.channel,
            ipv4: adapter.ipv4.clone(),
            netmask: adapter.netmask.clone(),
            ipv6: adapter.ipv6.clone(),
            gateway: adapter.gateway.clone(),
            dns: adapter.dns.clone(),
            ip_mode: adapter.ip_mode,
            dhcp: adapter.dhcp.clone(),
            error: adapter.dhcp.as_ref().and_then(|status| {
                if status.is_error() {
                    status.error.clone().or_else(|| Some(status.state.clone()))
                } else {
                    None
                }
            }),
        }
    }

    pub fn new(name: impl Into<String>, media: Media) -> Self {
        Self {
            name: name.into(),
            media,
            mac: String::new(),
            link_up: false,
            associated: false,
            wifi_state: None,
            essid: None,
            bssid: None,
            security: None,
            rssi: None,
            channel: None,
            ipv4: None,
            netmask: None,
            ipv6: None,
            gateway: None,
            dns: Vec::new(),
            ip_mode: IpMode::Unknown,
            dhcp: None,
            error: None,
        }
    }

    pub fn is_associated(&self) -> bool {
        match self.media {
            Media::Wired => self.link_up,
            Media::Wireless => self.link_up && self.wifi_state == Some(WifiState::Connected),
        }
    }
}

/// Trait the live network implementation and host mocks satisfy.  Nothing
/// here starts a listener; `connect_wifi` only writes wifictl/factotum state
/// and `start_dhcp_v4` starts the existing ipconfig lifecycle client.
pub trait NetworkBackend {
    fn list_interfaces(&mut self) -> Result<Vec<InterfaceStatus>, String>;
    fn trigger_wifi_scan(&mut self, interface: &str) -> Result<(), String>;
    fn scan_wifi(&mut self, interface: &str) -> Result<Vec<WifiNetwork>, String>;
    fn store_wifi_credential(&mut self, ssid: &str, password: &SecretString) -> Result<(), String>;
    fn connect_wifi(&mut self, interface: &str, settings: &WifiSettings) -> Result<(), String>;
    fn disconnect_wifi(&mut self, interface: &str) -> Result<(), String>;
    fn start_dhcp_v4(&mut self, interface: &str, ipv6_slaac: bool) -> Result<(), String>;
    fn apply_static_v4(
        &mut self,
        interface: &str,
        address_cidr: &str,
        gateway: Option<&str>,
        ipv6_slaac: bool,
        dns: &[String],
    ) -> Result<(), String>;
    fn apply_ipv6_slaac(&mut self, interface: &str) -> Result<(), String>;
    fn dhcp_status(&mut self, interface: &str) -> Result<Option<DhcpStatus>, String>;
    fn check_gateway(&mut self, interface: &str, gateway: &str) -> Result<(), String>;
    fn check_dns(
        &mut self,
        interface: &str,
        nameservers: &[String],
        host: &str,
    ) -> Result<(), String>;
    fn check_package_source(&mut self, source: &PackageSource) -> Result<(), String>;
    fn set_route_precedence(&mut self, _order: &[String]) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Apply and connectivity
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedInterface {
    pub interface: String,
    pub media: Media,
    pub ipv4_mode: String,
    pub ipv6_slaac: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyReport {
    pub route_order: Vec<String>,
    pub applied: Vec<AppliedInterface>,
    pub awaiting_association: Vec<String>,
    pub awaiting_link: Vec<String>,
}

/// Store a Wi-Fi secret in factotum and request association via wifictl.
/// Errors never include the password.
pub fn apply_wifi(
    backend: &mut dyn NetworkBackend,
    interface: &str,
    settings: &WifiSettings,
) -> Result<(), String> {
    settings.validate()?;
    if let Some(password) = &settings.password {
        backend.store_wifi_credential(&settings.ssid, password)?;
    }
    backend.connect_wifi(interface, settings)
}

pub fn scan_networks(
    backend: &mut dyn NetworkBackend,
    interface: &str,
    trigger: bool,
) -> Result<Vec<WifiNetwork>, String> {
    if trigger {
        backend.trigger_wifi_scan(interface)?;
    }
    backend.scan_wifi(interface)
}

fn apply_interface_ip(
    config: &NetworkConfig,
    interface: &str,
    backend: &mut dyn NetworkBackend,
) -> Result<AppliedInterface, String> {
    let spec = config
        .interfaces
        .get(interface)
        .ok_or_else(|| format!("unknown interface '{interface}'"))?;
    let media = config.media_for(interface);
    let ipv6_slaac = config.ipv6_slaac && spec.ipv6_link_local;
    let mode = match &spec.ipv4 {
        Ipv4Config::Mode(mode) if mode == "dhcp" => {
            backend.start_dhcp_v4(interface, ipv6_slaac)?;
            "dhcp".to_owned()
        }
        Ipv4Config::Mode(mode) if mode == "none" => {
            if ipv6_slaac {
                backend.apply_ipv6_slaac(interface)?;
            }
            "none".to_owned()
        }
        Ipv4Config::Cidr { address, gateway } => {
            backend.apply_static_v4(
                interface,
                address,
                gateway.as_deref(),
                ipv6_slaac,
                &config.nameservers,
            )?;
            format!("static {address}")
        }
        Ipv4Config::Mode(other) => {
            return Err(format!("interface '{interface}': invalid IPv4 mode '{other}'"));
        }
    };
    Ok(AppliedInterface { interface: interface.to_owned(), media, ipv4_mode: mode, ipv6_slaac })
}

/// Apply an already-validated configuration.  Interfaces are configured in
/// deterministic route precedence order.  Wireless interfaces must be
/// associated (or have a configured Wi-Fi selection that associates) before
/// DHCP/static IP configuration begins; unassociated wireless and down wired
/// interfaces are reported as pending rather than starting DHCP.
pub fn apply_network(
    config: &NetworkConfig,
    backend: &mut dyn NetworkBackend,
) -> Result<ApplyReport, String> {
    config.validate_string()?;
    let order = config.route_order();
    let mut report = ApplyReport {
        route_order: order.clone(),
        applied: Vec::new(),
        awaiting_association: Vec::new(),
        awaiting_link: Vec::new(),
    };
    let mut statuses = backend.list_interfaces()?;
    for interface in &order {
        let media = config.media_for(interface);
        let status =
            statuses.iter().find(|status| &status.name == interface).cloned().ok_or_else(|| {
                format!("interface '{interface}' is not present in the network stack")
            })?;
        if media == Media::Wireless {
            let desired_associated = status.is_associated()
                && match config.wifi.get(interface) {
                    Some(settings) => status.essid.as_deref() == Some(settings.ssid.as_str()),
                    None => true,
                };
            if !desired_associated {
                if let Some(settings) = config.wifi.get(interface) {
                    apply_wifi(backend, interface, settings)?;
                    statuses = backend.list_interfaces()?;
                    let refreshed = statuses
                        .iter()
                        .find(|status| &status.name == interface)
                        .ok_or_else(|| format!("interface '{interface}' disappeared"))?;
                    if !refreshed.is_associated() {
                        report.awaiting_association.push(interface.clone());
                        continue;
                    }
                } else {
                    report.awaiting_association.push(interface.clone());
                    continue;
                }
            }
        } else if !status.link_up {
            report.awaiting_link.push(interface.clone());
            continue;
        }
        report.applied.push(apply_interface_ip(config, interface, backend)?);
    }
    backend.set_route_precedence(&order)?;
    Ok(report)
}

/// Apply IP configuration to one interface after its link/association is
/// ready (used when polling a previously pending wireless interface).
pub fn apply_interface_ip_config(
    config: &NetworkConfig,
    interface: &str,
    backend: &mut dyn NetworkBackend,
) -> Result<AppliedInterface, String> {
    config.validate_string()?;
    apply_interface_ip(config, interface, backend)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageOutcome {
    Ok(String),
    Failed(String),
    Skipped(String),
}

impl StageOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    pub fn is_skipped(&self) -> bool {
        matches!(self, Self::Skipped(_))
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Ok(message) | Self::Failed(message) | Self::Skipped(message) => message,
        }
    }

    pub fn tag(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Failed(_) => "failed",
            Self::Skipped(_) => "skipped",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceCheck {
    pub interface: String,
    pub media: Media,
    pub link: StageOutcome,
    pub association: StageOutcome,
    pub address: StageOutcome,
    pub gateway: StageOutcome,
}

impl InterfaceCheck {
    pub fn ip_ready(&self) -> bool {
        self.link.is_ok()
            && !matches!(self.association, StageOutcome::Failed(_))
            && self.address.is_ok()
            && self.gateway.is_ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectivityReport {
    pub interfaces: Vec<InterfaceCheck>,
    pub dns: StageOutcome,
    pub package_source: StageOutcome,
    pub selected_interface: Option<String>,
    pub ready: bool,
    pub errors: Vec<String>,
}

impl ConnectivityReport {
    pub fn interface(&self, name: &str) -> Option<&InterfaceCheck> {
        self.interfaces.iter().find(|check| check.interface == name)
    }

    pub fn failed_stages(&self) -> Vec<String> {
        self.errors.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectivityTarget {
    pub dns_host: Option<String>,
    pub package_source: Option<PackageSource>,
}

impl Default for ConnectivityTarget {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectivityTarget {
    pub fn new() -> Self {
        Self { dns_host: None, package_source: None }
    }

    pub fn for_source(source: PackageSource) -> Self {
        let dns_host = source.remote_host();
        Self { dns_host, package_source: Some(source) }
    }

    pub fn with_dns_host(mut self, host: impl Into<String>) -> Self {
        self.dns_host = Some(host.into());
        self
    }

    pub fn with_package_source(mut self, source: PackageSource) -> Self {
        if self.dns_host.is_none() {
            self.dns_host = source.remote_host();
        }
        self.package_source = Some(source);
        self
    }
}

fn address_outcome(
    config: &NetworkConfig,
    spec: &NetworkInterfaceSpec,
    status: &InterfaceStatus,
) -> StageOutcome {
    if let Some(error) = &status.error {
        return StageOutcome::Failed(format!("interface error: {error}"));
    }
    let ipv6_slaac = config.ipv6_slaac && spec.ipv6_link_local;
    match &spec.ipv4 {
        Ipv4Config::Mode(mode) if mode == "dhcp" => {
            if let Some(dhcp) = &status.dhcp {
                if dhcp.is_error() {
                    return StageOutcome::Failed(format!(
                        "DHCP error: {}",
                        dhcp.error.as_deref().unwrap_or(&dhcp.state)
                    ));
                }
                if !dhcp.is_bound() {
                    let state = if dhcp.state.is_empty() { "unknown" } else { &dhcp.state };
                    return StageOutcome::Failed(format!("DHCP not bound (state={state})"));
                }
                match &status.ipv4 {
                    Some(ip) => StageOutcome::Ok(format!("DHCP bound ipv4={ip}")),
                    None => StageOutcome::Failed(
                        "DHCP bound but no IPv4 address is assigned".to_owned(),
                    ),
                }
            } else {
                match &status.ipv4 {
                    Some(ip) => StageOutcome::Ok(format!("ipv4={ip}")),
                    None => {
                        StageOutcome::Failed("no IPv4 address assigned (DHCP pending)".to_owned())
                    }
                }
            }
        }
        Ipv4Config::Mode(mode) if mode == "none" => {
            if ipv6_slaac {
                match &status.ipv6 {
                    Some(ip) => StageOutcome::Ok(format!("ipv6 SLAAC {ip}")),
                    None => StageOutcome::Failed("no IPv6 SLAAC address assigned".to_owned()),
                }
            } else {
                StageOutcome::Skipped("IPv4 and IPv6 autoconfiguration disabled".to_owned())
            }
        }
        Ipv4Config::Mode(other) => StageOutcome::Failed(format!("invalid IPv4 mode '{other}'")),
        Ipv4Config::Cidr { address, gateway } => {
            let expected_ip = address.split('/').next().unwrap_or(address);
            let Some(ip) = &status.ipv4 else {
                return StageOutcome::Failed(format!(
                    "no IPv4 address assigned (expected static {expected_ip})"
                ));
            };
            if ip != expected_ip {
                return StageOutcome::Failed(format!(
                    "ipv4 {ip} does not match configured static address {expected_ip}"
                ));
            }
            if let Some(gw) = gateway {
                match &status.gateway {
                    Some(actual) if actual != gw => {
                        return StageOutcome::Failed(format!(
                            "gateway {actual} does not match configured static gateway {gw}"
                        ));
                    }
                    None => {
                        return StageOutcome::Failed(
                            "static IPv4 has no default gateway".to_owned(),
                        );
                    }
                    _ => {}
                }
            }
            StageOutcome::Ok(format!("static ipv4={ip}"))
        }
    }
}

fn gateway_outcome(
    backend: &mut dyn NetworkBackend,
    spec: &NetworkInterfaceSpec,
    config: &NetworkConfig,
    status: &InterfaceStatus,
) -> StageOutcome {
    let ipv6_slaac = config.ipv6_slaac && spec.ipv6_link_local;
    if matches!(&spec.ipv4, Ipv4Config::Mode(mode) if mode == "none") && !ipv6_slaac {
        return StageOutcome::Skipped("no IP configuration/gateway requested".to_owned());
    }
    let Some(gateway) = status
        .gateway
        .as_deref()
        .filter(|gateway| !gateway.is_empty() && *gateway != "0.0.0.0" && *gateway != "::")
    else {
        return StageOutcome::Failed("no default gateway present".to_owned());
    };
    match backend.check_gateway(&status.name, gateway) {
        Ok(()) => StageOutcome::Ok(format!("default route via {gateway}")),
        Err(error) => StageOutcome::Failed(error),
    }
}

/// Stage-by-stage connectivity check.  Association, address assignment,
/// gateway, DNS, and the selected remote package source are explicit and
/// independently reportable; `ready` becomes true only when a preferred
/// interface and every requested stage succeed.
pub fn check_connectivity(
    config: &NetworkConfig,
    backend: &mut dyn NetworkBackend,
    target: &ConnectivityTarget,
) -> Result<ConnectivityReport, String> {
    config.validate_string()?;
    let order = config.route_order();
    let listed = backend.list_interfaces();
    let list_error = listed.as_ref().err().cloned();
    let statuses = listed.unwrap_or_default();

    let mut checks = Vec::new();
    let mut errors = Vec::new();
    for name in &order {
        let Some(spec) = config.interfaces.get(name) else { continue };
        let media = config.media_for(name);
        let status = statuses.iter().find(|status| &status.name == name);
        let check = if let Some(error) = &list_error {
            InterfaceCheck {
                interface: name.clone(),
                media,
                link: StageOutcome::Failed(format!("interface enumeration failed: {error}")),
                association: StageOutcome::Skipped("interface enumeration failed".to_owned()),
                address: StageOutcome::Skipped("interface enumeration failed".to_owned()),
                gateway: StageOutcome::Skipped("interface enumeration failed".to_owned()),
            }
        } else if let Some(status) = status {
            let link = if status.link_up {
                StageOutcome::Ok("link up".to_owned())
            } else {
                StageOutcome::Failed("link down".to_owned())
            };
            let association = if media == Media::Wireless {
                if status.is_associated() {
                    let essid = status.essid.as_deref().unwrap_or("-");
                    StageOutcome::Ok(format!("associated to {essid}"))
                } else {
                    let state = status.wifi_state.map(WifiState::as_str).unwrap_or("unknown");
                    StageOutcome::Failed(format!("not associated (state={state})"))
                }
            } else {
                StageOutcome::Skipped("wired interface: association not applicable".to_owned())
            };
            let address = if status.link_up && (media == Media::Wired || status.is_associated()) {
                address_outcome(config, spec, status)
            } else if !status.link_up {
                StageOutcome::Skipped("link down".to_owned())
            } else {
                StageOutcome::Skipped("wireless not associated".to_owned())
            };
            let gateway = if status.link_up && (media == Media::Wired || status.is_associated()) {
                gateway_outcome(backend, spec, config, status)
            } else if !status.link_up {
                StageOutcome::Skipped("link down".to_owned())
            } else {
                StageOutcome::Skipped("wireless not associated".to_owned())
            };
            InterfaceCheck { interface: name.clone(), media, link, association, address, gateway }
        } else {
            InterfaceCheck {
                interface: name.clone(),
                media,
                link: StageOutcome::Failed("interface not present in the network stack".to_owned()),
                association: StageOutcome::Skipped("interface not present".to_owned()),
                address: StageOutcome::Skipped("interface not present".to_owned()),
                gateway: StageOutcome::Skipped("interface not present".to_owned()),
            }
        };
        push_check_errors(&check, &mut errors);
        checks.push(check);
    }

    let selected =
        checks.iter().find(|check| check.ip_ready()).map(|check| check.interface.clone());

    let probe_iface = selected.clone().or_else(|| order.first().cloned()).unwrap_or_default();
    let servers: Vec<String> = if !config.nameservers.is_empty() {
        config.nameservers.clone()
    } else {
        statuses
            .iter()
            .find(|status| !status.dns.is_empty())
            .map(|status| status.dns.clone())
            .unwrap_or_default()
    };
    let probe_host = target
        .dns_host
        .clone()
        .or_else(|| target.package_source.as_ref().and_then(PackageSource::remote_host));
    let dns = match probe_host {
        None => StageOutcome::Failed(
            "no DNS probe host available (set dns_host or a remote package source)".to_owned(),
        ),
        Some(host) => {
            if servers.is_empty() {
                StageOutcome::Failed("no DNS servers configured or leased".to_owned())
            } else if probe_iface.is_empty() {
                StageOutcome::Failed("no configured interface for DNS probe".to_owned())
            } else {
                match backend.check_dns(&probe_iface, &servers, &host) {
                    Ok(()) => {
                        StageOutcome::Ok(format!("resolved {host} via {}", servers.join(",")))
                    }
                    Err(error) => StageOutcome::Failed(error),
                }
            }
        }
    };
    if let StageOutcome::Failed(message) = &dns {
        errors.push(format!("dns: {message}"));
    }

    let package_source = match &target.package_source {
        None => StageOutcome::Skipped("no remote package source selected".to_owned()),
        Some(source) => match backend.check_package_source(source) {
            Ok(()) => {
                StageOutcome::Ok(format!("package source reachable: {}", source_label(source)))
            }
            Err(error) => StageOutcome::Failed(error),
        },
    };
    if let StageOutcome::Failed(message) = &package_source {
        errors.push(format!("package source: {message}"));
    }

    if selected.is_none() && list_error.is_none() {
        errors.push("no interface passed link/association/address/gateway checks".to_owned());
    }
    let package_ready = match &target.package_source {
        None => !package_source.is_failed(),
        Some(_) => package_source.is_ok(),
    };
    let ready = selected.is_some() && dns.is_ok() && package_ready;

    Ok(ConnectivityReport {
        interfaces: checks,
        dns,
        package_source,
        selected_interface: selected,
        ready,
        errors,
    })
}

fn push_check_errors(check: &InterfaceCheck, errors: &mut Vec<String>) {
    for (stage, outcome) in [
        ("link", &check.link),
        ("association", &check.association),
        ("address", &check.address),
        ("gateway", &check.gateway),
    ] {
        if let StageOutcome::Failed(message) = outcome {
            errors.push(format!("{}: {stage}: {message}", check.interface));
        }
    }
}

fn source_label(source: &PackageSource) -> String {
    match source {
        PackageSource::Local { root } => root.display().to_string(),
        PackageSource::Venti { index_path, .. } => index_path.display().to_string(),
        PackageSource::Remote { .. } => source
            .remote_host()
            .map(|host| format!("https?://{host}"))
            .unwrap_or_else(|| "remote source".to_owned()),
    }
}

// ---------------------------------------------------------------------------
// Live backend: configurable /net, /mnt/factotum and /bin/ipconfig roots
// ---------------------------------------------------------------------------

#[cfg(target_os = "r9")]
pub(crate) fn ensure_live_network_devices(
    net_root: &Path,
    ipconfig_bin: &Path,
) -> Result<(), String> {
    use std::os::r9::{MountFlags, bind};
    if net_root != Path::new("/net") {
        return Ok(());
    }
    if net_root.join("ipifc").exists() {
        return Ok(());
    }
    if !net_root.exists() {
        fs::create_dir_all(net_root)
            .map_err(|error| format!("create {}: {error}", net_root.display()))?;
    }
    if !net_root.join("ether0").exists() {
        bind(Path::new("#l"), net_root, MountFlags::MAFTER)
            .map_err(|error| format!("bind #l /net: {error}"))?;
    }
    if !net_root.join("ipifc").exists() {
        bind(Path::new("#I"), net_root, MountFlags::MAFTER)
            .map_err(|error| format!("bind #I /net: {error}"))?;
    }
    let _ = Command::new(ipconfig_bin)
        .args(["loopback", "/dev/null"])
        .stdin(Stdio::null())
        .output();
    if !net_root.join("ipifc").exists() {
        return Err("network devices bound but /net/ipifc is missing".to_owned());
    }
    Ok(())
}

#[cfg(not(target_os = "r9"))]
fn ensure_live_network_devices(_net_root: &Path, _ipconfig_bin: &Path) -> Result<(), String> {
    Ok(())
}

pub struct LiveNetwork {
    net_root: PathBuf,
    factotum_ctl: PathBuf,
    factotum_rpc: PathBuf,
    ipconfig_bin: PathBuf,
    status_dir: PathBuf,
    log_dir: PathBuf,
    hostname: String,
    children: BTreeMap<String, Child>,
    exits: BTreeMap<String, String>,
}

impl Default for LiveNetwork {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveNetwork {
    pub fn new() -> Self {
        let hostname = std::env::var("sysname")
            .or_else(|_| std::env::var("site"))
            .unwrap_or_else(|_| "r9".to_owned());
        Self {
            net_root: PathBuf::from("/net"),
            factotum_ctl: PathBuf::from("/mnt/factotum/ctl"),
            factotum_rpc: PathBuf::from("/mnt/factotum/rpc"),
            ipconfig_bin: PathBuf::from("/bin/ipconfig"),
            status_dir: PathBuf::from("/tmp"),
            log_dir: PathBuf::from("/tmp"),
            hostname,
            children: BTreeMap::new(),
            exits: BTreeMap::new(),
        }
    }

    fn ensure_devices(&self) -> Result<(), String> {
        ensure_live_network_devices(&self.net_root, &self.ipconfig_bin)
    }

    pub fn with_net_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.net_root = root.into();
        self
    }

    pub fn with_factotum_paths(mut self, ctl: impl Into<PathBuf>, rpc: impl Into<PathBuf>) -> Self {
        self.factotum_ctl = ctl.into();
        self.factotum_rpc = rpc.into();
        self
    }

    pub fn with_paths(
        mut self,
        net_root: impl Into<PathBuf>,
        factotum_ctl: impl Into<PathBuf>,
    ) -> Self {
        self.net_root = net_root.into();
        self.factotum_ctl = factotum_ctl.into();
        self
    }

    pub fn with_ipconfig(
        mut self,
        bin: impl Into<PathBuf>,
        status_dir: impl Into<PathBuf>,
        log_dir: impl Into<PathBuf>,
        hostname: impl Into<String>,
    ) -> Self {
        self.ipconfig_bin = bin.into();
        self.status_dir = status_dir.into();
        self.log_dir = log_dir.into();
        self.hostname = hostname.into();
        self
    }

    fn net_backend(&self) -> LiveNetBackend {
        LiveNetBackend::with_roots([self.net_root.to_string_lossy().into_owned()]).with_ipconfig(
            self.ipconfig_bin.clone(),
            self.status_dir.clone(),
            self.log_dir.clone(),
            self.hostname.clone(),
        )
    }

    fn factotum_backend(&self) -> LiveFactotumBackend {
        LiveFactotumBackend::with_paths(self.factotum_ctl.clone(), self.factotum_rpc.clone())
    }

    fn status_path(&self, interface: &str) -> PathBuf {
        self.status_dir.join(format!("ipconfig-{interface}.status"))
    }

    fn lock_path(&self, interface: &str) -> PathBuf {
        self.status_dir.join(format!("ipconfig-{interface}.lock"))
    }

    fn log_path(&self, interface: &str) -> PathBuf {
        self.log_dir.join(format!("netmgr-ipconfig-{interface}.log"))
    }

    fn existing_lifecycle_active(&self, interface: &str) -> bool {
        let lock = self.lock_path(interface);
        if !lock.exists() {
            return false;
        }
        if !Path::new("/proc").is_dir() {
            return true;
        }
        let pid = fs::read_to_string(&lock).ok().and_then(|text| {
            text.lines().find_map(|line| {
                line.trim().strip_prefix("pid=").and_then(|v| v.trim().parse::<u32>().ok())
            })
        });
        match pid {
            Some(pid) if Path::new(&format!("/proc/{pid}/status")).is_file() => true,
            _ => {
                let _ = fs::remove_file(&lock);
                false
            }
        }
    }

    fn check_child(&mut self, interface: &str) {
        let mut finished: Option<Result<(), String>> = None;
        if let Some(child) = self.children.get_mut(interface) {
            match child.try_wait() {
                Ok(Some(status)) => {
                    finished = Some(if status.success() {
                        Ok(())
                    } else {
                        Err(format!(
                            "ipconfig exited with {}",
                            status
                                .code()
                                .map(|code| format!("status {code}"))
                                .unwrap_or_else(|| "no exit status".to_owned())
                        ))
                    });
                }
                Ok(None) => {}
                Err(error) => finished = Some(Err(format!("ipconfig wait failed: {error}"))),
            }
        }
        if let Some(result) = finished {
            self.children.remove(interface);
            if let Err(error) = result {
                self.exits.insert(interface.to_owned(), error);
            }
        }
    }

    fn stop_child(&mut self, interface: &str) {
        if let Some(mut child) = self.children.remove(interface) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn log_tail(&self, interface: &str) -> Option<String> {
        let text = fs::read_to_string(self.log_path(interface)).ok()?;
        let line = text.lines().rev().map(str::trim).find(|line| !line.is_empty())?;
        let mut out: String = line.chars().take(200).collect();
        if out.len() < line.len() {
            out.push_str("...");
        }
        Some(out)
    }

    fn append_ndb_record(&self, address: &str, dns: &[String]) -> Result<(), String> {
        let path = self.net_root.join("ndb");
        let mut line = format!("ip={address} sys={}", self.hostname);
        for server in dns {
            line.push_str(&format!(" dns={server}"));
        }
        line.push('\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("ndb {}: {e}", path.display()))?;
        file.write_all(line.as_bytes()).map_err(|e| format!("ndb {}: {e}", path.display()))
    }

    fn run_ipconfig(&self, args: &[String], what: &str) -> Result<(), String> {
        let output =
            Command::new(&self.ipconfig_bin).args(args).stdin(Stdio::null()).output().map_err(
                |e| format!("ipconfig spawn {} failed: {e}", self.ipconfig_bin.display()),
            )?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().last().unwrap_or("").trim();
        if detail.is_empty() {
            Err(format!("{what}: ipconfig exited with {}", output.status))
        } else {
            let mut cut: String = detail.chars().take(200).collect();
            if cut.len() < detail.len() {
                cut.push_str("...");
            }
            Err(format!("{what}: ipconfig exited with {}: {cut}", output.status))
        }
    }
}

impl Drop for LiveNetwork {
    fn drop(&mut self) {
        let keys: Vec<String> = self.children.keys().cloned().collect();
        for key in keys {
            self.stop_child(&key);
        }
    }
}

impl NetworkBackend for LiveNetwork {
    fn list_interfaces(&mut self) -> Result<Vec<InterfaceStatus>, String> {
        self.ensure_devices()?;
        let mut net = self.net_backend();
        let adapters = net.list_adapters()?;
        Ok(adapters.iter().map(InterfaceStatus::from_adapter).collect())
    }

    fn trigger_wifi_scan(&mut self, interface: &str) -> Result<(), String> {
        self.ensure_devices()?;
        let mut net = self.net_backend();
        net.trigger_scan(interface)
    }

    fn scan_wifi(&mut self, interface: &str) -> Result<Vec<WifiNetwork>, String> {
        self.ensure_devices()?;
        let mut net = self.net_backend();
        net.scan_wifi(interface)
    }

    fn store_wifi_credential(&mut self, ssid: &str, password: &SecretString) -> Result<(), String> {
        let mut fact = self.factotum_backend();
        fact.store(ssid, password)
    }

    fn connect_wifi(&mut self, interface: &str, settings: &WifiSettings) -> Result<(), String> {
        settings.validate()?;
        self.ensure_devices()?;
        let mut net = self.net_backend();
        net.connect_wifi(interface, &settings.ssid, settings.security, settings.password.as_ref())
    }

    fn disconnect_wifi(&mut self, interface: &str) -> Result<(), String> {
        self.ensure_devices()?;
        let mut net = self.net_backend();
        net.disconnect_wifi(interface)
    }

    fn start_dhcp_v4(&mut self, interface: &str, ipv6_slaac: bool) -> Result<(), String> {
        validate_interface_name(interface)?;
        self.ensure_devices()?;
        if !self.net_root.join(interface).exists() {
            return Err(format!("no such interface {interface}"));
        }
        if self.existing_lifecycle_active(interface) {
            return Ok(());
        }
        self.stop_child(interface);
        self.exits.remove(interface);
        fs::create_dir_all(&self.log_dir)
            .map_err(|e| format!("ipconfig log dir {}: {e}", self.log_dir.display()))?;
        let log_path = self.log_path(interface);
        let mut log = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .map_err(|e| format!("ipconfig log {}: {e}", log_path.display()))?;
        let _ = writeln!(
            log,
            "inst: starting ipconfig DHCPv4 generation for {}{}",
            self.net_root.join(interface).display(),
            if ipv6_slaac { " with IPv6 SLAAC/RA" } else { "" }
        );
        let stderr_log =
            log.try_clone().map_err(|e| format!("ipconfig log {}: {e}", log_path.display()))?;
        let mut command = Command::new(&self.ipconfig_bin);
        command.arg("-L");
        if ipv6_slaac {
            command.arg("-6");
        }
        if self.net_root != Path::new("/net") {
            command.arg("-x").arg(&self.net_root);
        }
        command
            .args(["-h", &self.hostname, "ether", &format!("/net/{interface}")])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr_log));
        match command.spawn() {
            Ok(child) => {
                self.children.insert(interface.to_owned(), child);
                Ok(())
            }
            Err(error) => {
                Err(format!("ipconfig spawn {} failed: {error}", self.ipconfig_bin.display()))
            }
        }
    }

    fn apply_static_v4(
        &mut self,
        interface: &str,
        address_cidr: &str,
        gateway: Option<&str>,
        ipv6_slaac: bool,
        dns: &[String],
    ) -> Result<(), String> {
        validate_interface_name(interface)?;
        let cidr = validate_static_cidr(address_cidr)?;
        let (address, prefix) = cidr.split_once('/').expect("validated CIDR has slash");
        let gateway = match gateway {
            Some(gateway) => Some(validate_ipv4_addr(gateway, "gateway")?),
            None => None,
        };
        self.ensure_devices()?;
        let mut args = Vec::new();
        if ipv6_slaac {
            args.push("-6".to_owned());
        }
        if self.net_root != Path::new("/net") {
            args.push("-x".to_owned());
            args.push(self.net_root.to_string_lossy().into_owned());
        }
        if let Some(gateway) = &gateway {
            args.push("-g".to_owned());
            args.push(gateway.clone());
        }
        args.extend([
            "-h".to_owned(),
            self.hostname.clone(),
            "ether".to_owned(),
            format!("/net/{interface}"),
            "add".to_owned(),
            address.to_owned(),
            prefix.to_owned(),
        ]);
        self.run_ipconfig(&args, &format!("static configure {interface}"))?;
        if !dns.is_empty() {
            self.append_ndb_record(address, dns)?;
        }
        Ok(())
    }

    fn apply_ipv6_slaac(&mut self, interface: &str) -> Result<(), String> {
        validate_interface_name(interface)?;
        self.ensure_devices()?;
        let mut args = vec!["-6".to_owned()];
        if self.net_root != Path::new("/net") {
            args.push("-x".to_owned());
            args.push(self.net_root.to_string_lossy().into_owned());
        }
        args.extend([
            "-h".to_owned(),
            self.hostname.clone(),
            "ether".to_owned(),
            format!("/net/{interface}"),
        ]);
        self.run_ipconfig(&args, &format!("IPv6 SLAAC configure {interface}"))
    }

    fn dhcp_status(&mut self, interface: &str) -> Result<Option<DhcpStatus>, String> {
        self.check_child(interface);
        let path = self.status_path(interface);
        let mut status = match fs::read_to_string(&path) {
            Ok(text) => Some(parse_ipconfig_status(&text, interface)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("ipconfig status {}: {error}", path.display())),
        };
        if let Some(failure) = self.exits.get(interface).cloned() {
            let mut failed = status.take().unwrap_or_default();
            let mut message = match failed.error.take() {
                Some(existing) if !existing.is_empty() => format!("{existing}; {failure}"),
                _ => failure,
            };
            if let Some(tail) = self.log_tail(interface) {
                message.push_str(": ");
                message.push_str(&tail);
            }
            failed.state = "error".to_owned();
            failed.error = Some(message);
            status = Some(failed);
        }
        Ok(status)
    }

    fn check_gateway(&mut self, _interface: &str, gateway: &str) -> Result<(), String> {
        self.ensure_devices()?;
        let path = self.net_root.join("iproute");
        let text =
            fs::read_to_string(&path).map_err(|e| format!("iproute {}: {e}", path.display()))?;
        for route in parse_iproute(&text) {
            let v4_default = (route.target == "0.0.0.0" || route.target == "0")
                && (route.mask == "0.0.0.0" || route.mask == "0");
            let v6_default = route.target == "::" && (route.mask == "::" || route.mask == "0");
            if (v4_default || v6_default) && route.gateway == gateway {
                return Ok(());
            }
        }
        Err(format!("no default route via {gateway}"))
    }

    fn check_dns(
        &mut self,
        _interface: &str,
        nameservers: &[String],
        host: &str,
    ) -> Result<(), String> {
        if nameservers.is_empty() {
            return Err("no DNS servers configured".to_owned());
        }
        if host.trim().is_empty() {
            return Err("empty DNS probe host".to_owned());
        }
        self.ensure_devices()?;
        let addresses =
            (host, 0u16).to_socket_addrs().map_err(|e| format!("resolve {host}: {e}"))?;
        if addresses.count() == 0 {
            return Err(format!("resolve {host}: no addresses"));
        }
        Ok(())
    }

    fn check_package_source(&mut self, source: &PackageSource) -> Result<(), String> {
        probe_source(source)
    }

    fn set_route_precedence(&mut self, _order: &[String]) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Host-testable mock backend
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq)]
pub struct MockConnectCall {
    pub interface: String,
    pub ssid: String,
    pub security: WifiSecurity,
    pub password: Option<SecretString>,
}

impl fmt::Debug for MockConnectCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockConnectCall")
            .field("interface", &self.interface)
            .field("ssid", &self.ssid)
            .field("security", &self.security)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MockStaticCall {
    pub interface: String,
    pub address_cidr: String,
    pub gateway: Option<String>,
    pub ipv6_slaac: bool,
    pub dns: Vec<String>,
}

pub struct MockNetwork {
    pub interfaces: Vec<InterfaceStatus>,
    pub scans: BTreeMap<String, Vec<WifiNetwork>>,
    pub fail_list: Option<String>,
    pub fail_scan: BTreeMap<String, String>,
    pub fail_store: Option<String>,
    pub fail_connect: Option<String>,
    pub fail_disconnect: Option<String>,
    pub fail_dhcp: Option<String>,
    pub fail_static: Option<String>,
    pub fail_ipv6: Option<String>,
    pub dhcp_statuses: BTreeMap<String, DhcpStatus>,
    pub fail_dhcp_status: BTreeMap<String, String>,
    pub fail_gateway: Option<String>,
    pub fail_dns: Option<String>,
    pub package_source_result: Option<Result<(), String>>,
    pub stored_credentials: BTreeMap<String, SecretString>,
    pub connect_calls: Vec<MockConnectCall>,
    pub disconnect_calls: Vec<String>,
    pub trigger_scan_calls: Vec<String>,
    pub scan_calls: Vec<String>,
    pub dhcp_calls: Vec<(String, bool)>,
    pub static_calls: Vec<MockStaticCall>,
    pub ipv6_calls: Vec<String>,
    pub route_order_calls: Vec<Vec<String>>,
}

impl Default for MockNetwork {
    fn default() -> Self {
        Self::new()
    }
}

impl MockNetwork {
    pub fn new() -> Self {
        Self {
            interfaces: Vec::new(),
            scans: BTreeMap::new(),
            fail_list: None,
            fail_scan: BTreeMap::new(),
            fail_store: None,
            fail_connect: None,
            fail_disconnect: None,
            fail_dhcp: None,
            fail_static: None,
            fail_ipv6: None,
            dhcp_statuses: BTreeMap::new(),
            fail_dhcp_status: BTreeMap::new(),
            fail_gateway: None,
            fail_dns: None,
            package_source_result: None,
            stored_credentials: BTreeMap::new(),
            connect_calls: Vec::new(),
            disconnect_calls: Vec::new(),
            trigger_scan_calls: Vec::new(),
            scan_calls: Vec::new(),
            dhcp_calls: Vec::new(),
            static_calls: Vec::new(),
            ipv6_calls: Vec::new(),
            route_order_calls: Vec::new(),
        }
    }

    pub fn with_interfaces(interfaces: Vec<InterfaceStatus>) -> Self {
        let mut mock = Self::new();
        mock.interfaces = interfaces;
        mock
    }

    pub fn interface_mut(&mut self, name: &str) -> Option<&mut InterfaceStatus> {
        self.interfaces.iter_mut().find(|iface| iface.name == name)
    }
}

impl NetworkBackend for MockNetwork {
    fn list_interfaces(&mut self) -> Result<Vec<InterfaceStatus>, String> {
        if let Some(error) = &self.fail_list {
            return Err(error.clone());
        }
        Ok(self.interfaces.clone())
    }

    fn trigger_wifi_scan(&mut self, interface: &str) -> Result<(), String> {
        self.trigger_scan_calls.push(interface.to_owned());
        if let Some(error) = self.fail_scan.get(interface) {
            return Err(error.clone());
        }
        Ok(())
    }

    fn scan_wifi(&mut self, interface: &str) -> Result<Vec<WifiNetwork>, String> {
        self.scan_calls.push(interface.to_owned());
        if let Some(error) = self.fail_scan.get(interface) {
            return Err(error.clone());
        }
        Ok(self.scans.get(interface).cloned().unwrap_or_default())
    }

    fn store_wifi_credential(&mut self, ssid: &str, password: &SecretString) -> Result<(), String> {
        if let Some(error) = &self.fail_store {
            return Err(error.clone());
        }
        netmgr::wire::validate_wifi_credential_value(ssid, "essid")
            .map_err(|e| format!("wifi: {e}"))?;
        netmgr::wire::validate_wifi_credential_value(password.expose(), "password")
            .map_err(|e| format!("wifi: {e}"))?;
        self.stored_credentials.insert(ssid.to_owned(), password.clone());
        Ok(())
    }

    fn connect_wifi(&mut self, interface: &str, settings: &WifiSettings) -> Result<(), String> {
        settings.validate()?;
        self.connect_calls.push(MockConnectCall {
            interface: interface.to_owned(),
            ssid: settings.ssid.clone(),
            security: settings.security,
            password: settings.password.clone(),
        });
        if let Some(error) = &self.fail_connect {
            return Err(error.clone());
        }
        let Some(iface) = self.interface_mut(interface) else {
            return Err(format!("no such interface {interface}"));
        };
        iface.link_up = true;
        iface.wifi_state = Some(WifiState::Connected);
        iface.associated = true;
        iface.essid = Some(settings.ssid.clone());
        iface.security = Some(settings.security);
        Ok(())
    }

    fn disconnect_wifi(&mut self, interface: &str) -> Result<(), String> {
        self.disconnect_calls.push(interface.to_owned());
        if let Some(error) = &self.fail_disconnect {
            return Err(error.clone());
        }
        let Some(iface) = self.interface_mut(interface) else {
            return Err(format!("no such interface {interface}"));
        };
        iface.link_up = false;
        iface.associated = false;
        iface.wifi_state = Some(WifiState::Disconnected);
        iface.essid = None;
        Ok(())
    }

    fn start_dhcp_v4(&mut self, interface: &str, ipv6_slaac: bool) -> Result<(), String> {
        if let Some(error) = &self.fail_dhcp {
            return Err(error.clone());
        }
        self.dhcp_calls.push((interface.to_owned(), ipv6_slaac));
        Ok(())
    }

    fn apply_static_v4(
        &mut self,
        interface: &str,
        address_cidr: &str,
        gateway: Option<&str>,
        ipv6_slaac: bool,
        dns: &[String],
    ) -> Result<(), String> {
        if let Some(error) = &self.fail_static {
            return Err(error.clone());
        }
        self.static_calls.push(MockStaticCall {
            interface: interface.to_owned(),
            address_cidr: address_cidr.to_owned(),
            gateway: gateway.map(str::to_owned),
            ipv6_slaac,
            dns: dns.to_vec(),
        });
        if let Some(iface) = self.interface_mut(interface) {
            iface.ipv4 = Some(address_cidr.split('/').next().unwrap_or(address_cidr).to_owned());
            iface.gateway = gateway.map(str::to_owned);
            iface.dns = dns.to_vec();
            iface.ip_mode = IpMode::Static;
        }
        Ok(())
    }

    fn apply_ipv6_slaac(&mut self, interface: &str) -> Result<(), String> {
        if let Some(error) = &self.fail_ipv6 {
            return Err(error.clone());
        }
        self.ipv6_calls.push(interface.to_owned());
        Ok(())
    }

    fn dhcp_status(&mut self, interface: &str) -> Result<Option<DhcpStatus>, String> {
        if let Some(error) = self.fail_dhcp_status.get(interface) {
            return Err(error.clone());
        }
        Ok(self.dhcp_statuses.get(interface).cloned())
    }

    fn check_gateway(&mut self, _interface: &str, gateway: &str) -> Result<(), String> {
        if let Some(error) = &self.fail_gateway {
            return Err(error.clone());
        }
        if gateway.trim().is_empty() {
            return Err("empty gateway".to_owned());
        }
        Ok(())
    }

    fn check_dns(
        &mut self,
        _interface: &str,
        nameservers: &[String],
        host: &str,
    ) -> Result<(), String> {
        if let Some(error) = &self.fail_dns {
            return Err(error.clone());
        }
        if nameservers.is_empty() {
            return Err("no DNS servers configured".to_owned());
        }
        if host.trim().is_empty() {
            return Err("empty DNS probe host".to_owned());
        }
        Ok(())
    }

    fn check_package_source(&mut self, source: &PackageSource) -> Result<(), String> {
        if let Some(result) = &self.package_source_result {
            return result.clone();
        }
        probe_source(source)
    }

    fn set_route_precedence(&mut self, order: &[String]) -> Result<(), String> {
        self.route_order_calls.push(order.to_vec());
        Ok(())
    }
}
