#![forbid(unsafe_code)]

//! Pure data models shared by the wizard frontends, the layout editor and the
//! networking/package staging integration hooks.  No module here performs I/O
//! or contacts a real device.

use std::path::Path;

use r9_nixcfg::r9_desktop_config::{self, GeometryValue, StartupWindow};
use r9_nixcfg::schema::DesktopBarSpec;

use crate::secret::{SecretString, WizardSecrets};

pub const DEFAULT_USERNAME: &str = "glenda";
pub const DEFAULT_USER_UID: &str = "1000";

/// The first console user.  Passwords live in `WizardSecrets`, never here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstUserConfig {
    pub username: String,
    pub uid: String,
    pub groups: Vec<String>,
    pub home: String,
    pub shell: String,
    pub packages: Vec<String>,
}

impl Default for FirstUserConfig {
    fn default() -> Self {
        Self {
            username: DEFAULT_USERNAME.to_owned(),
            uid: DEFAULT_USER_UID.to_owned(),
            groups: vec!["wheel".to_owned(), "compute".to_owned()],
            home: format!("/usr/{DEFAULT_USERNAME}"),
            shell: "/bin/rc".to_owned(),
            packages: Vec::new(),
        }
    }
}

impl FirstUserConfig {
    pub fn sync_home(&mut self) {
        self.home = format!("/usr/{}", self.username);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkKind {
    Wired,
    Wireless,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wired => "wired",
            Self::Wireless => "wireless",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "wired" | "ether" => Some(Self::Wired),
            "wireless" | "wifi" | "wlan" => Some(Self::Wireless),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WifiSecurity {
    Open,
    Wpa2Psk,
    Wpa3Sae,
    Wpa2Wpa3,
}

impl WifiSecurity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Wpa2Psk => "wpa2-psk",
            Self::Wpa3Sae => "wpa3-sae",
            Self::Wpa2Wpa3 => "wpa2-wpa3",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "open" | "none" => Some(Self::Open),
            "wpa2" | "wpa2-psk" | "wpa2_psk" | "psk" => Some(Self::Wpa2Psk),
            "wpa3" | "wpa3-sae" | "sae" => Some(Self::Wpa3Sae),
            "wpa2-wpa3" | "wpa2/wpa3" | "mixed" => Some(Self::Wpa2Wpa3),
            _ => None,
        }
    }

    pub fn requires_password(self) -> bool {
        !matches!(self, Self::Open)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiScanEntry {
    pub ssid: String,
    pub security: WifiSecurity,
    pub signal_dbm: i32,
    pub channel: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub struct WifiConfig {
    pub ssid: String,
    pub security: WifiSecurity,
    pub password: Option<SecretString>,
    pub selected: bool,
    pub hidden: bool,
    pub scan_results: Vec<WifiScanEntry>,
}

impl Default for WifiConfig {
    fn default() -> Self {
        Self {
            ssid: String::new(),
            security: WifiSecurity::Wpa2Psk,
            password: None,
            selected: false,
            hidden: false,
            scan_results: Vec::new(),
        }
    }
}

impl std::fmt::Debug for WifiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WifiConfig")
            .field("ssid", &self.ssid)
            .field("security", &self.security)
            .field("password", &self.password)
            .field("selected", &self.selected)
            .field("hidden", &self.hidden)
            .field("scan_results", &self.scan_results)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ipv4Mode {
    Dhcp,
    Static { address: String, gateway: Option<String>, dns: Vec<String> },
}

impl Default for Ipv4Mode {
    fn default() -> Self {
        Self::Dhcp
    }
}

impl Ipv4Mode {
    pub fn mode_label(&self) -> &'static str {
        match self {
            Self::Dhcp => "dhcp",
            Self::Static { .. } => "static",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NicConfig {
    pub name: String,
    pub mac: String,
    pub kind: LinkKind,
    pub link_up: bool,
    pub ipv4: Ipv4Mode,
    /// Per-NIC IPv6 SLAAC state (model-only until the Nix schema grows it).
    pub ipv6_slaac: bool,
    /// Per-NIC IPv6 router advertisements (model-only until the Nix schema grows it).
    pub ipv6_ra: bool,
    pub ipv6_link_local: bool,
    pub mesh_role: String,
    pub wifi: Option<WifiConfig>,
    pub addresses: Vec<String>,
    pub gateway: Option<String>,
}

impl NicConfig {
    pub fn new_wired(name: impl Into<String>, mac: impl Into<String>, link_up: bool) -> Self {
        Self {
            name: name.into(),
            mac: mac.into(),
            kind: LinkKind::Wired,
            link_up,
            ipv4: Ipv4Mode::Dhcp,
            ipv6_slaac: true,
            ipv6_ra: true,
            ipv6_link_local: true,
            mesh_role: "internal".to_owned(),
            wifi: None,
            addresses: Vec::new(),
            gateway: None,
        }
    }

    pub fn new_wireless(
        name: impl Into<String>,
        mac: impl Into<String>,
        link_up: bool,
    ) -> Self {
        let mut nic = Self::new_wired(name, mac, link_up);
        nic.kind = LinkKind::Wireless;
        nic.wifi = Some(WifiConfig::default());
        nic
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnectivityStatus {
    pub address_assigned: bool,
    pub gateway_reachable: bool,
    pub dns_resolved: bool,
    pub package_source_reachable: bool,
}

impl ConnectivityStatus {
    pub fn all_ok(self) -> bool {
        self.address_assigned
            && self.gateway_reachable
            && self.dns_resolved
            && self.package_source_reachable
    }

    pub fn summary(self) -> String {
        let mark = |flag: bool| if flag { "ok" } else { "pending" };
        format!(
            "address={} gateway={} dns={} package-source={}",
            mark(self.address_assigned),
            mark(self.gateway_reachable),
            mark(self.dns_resolved),
            mark(self.package_source_reachable)
        )
    }
}

/// Wired/wireless NIC inventory, per-NIC configuration, route precedence and
/// the last connectivity probe result.  Wi-Fi passwords stay in `WizardSecrets`
/// and are never serialized into Nix.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkState {
    pub nics: Vec<NicConfig>,
    /// Deterministic NIC precedence, highest first (wired before wireless by default).
    pub route_precedence: Vec<String>,
    pub nameservers: Vec<String>,
    pub connectivity: ConnectivityStatus,
}

impl NetworkState {
    pub fn from_probed(nics: &[(String, String, bool, bool)]) -> Self {
        let mut state = Self::default();
        for (name, mac, link_up, wireless) in nics {
            let kind = if *wireless || name.starts_with("wl") || name.contains("wifi") {
                LinkKind::Wireless
            } else {
                LinkKind::Wired
            };
            let mut nic = NicConfig::new_wired(name.clone(), mac.clone(), *link_up);
            if kind == LinkKind::Wireless {
                nic.kind = LinkKind::Wireless;
                nic.wifi = Some(WifiConfig::default());
            }
            state.nics.push(nic);
        }
        state.rebuild_route_precedence();
        state
    }

    /// Deterministic wired-before-wireless precedence for any NICs not yet ordered.
    pub fn rebuild_route_precedence(&mut self) {
        let mut ordered: Vec<String> = Vec::new();
        for nic in &self.nics {
            if nic.kind == LinkKind::Wired && !ordered.contains(&nic.name) {
                ordered.push(nic.name.clone());
            }
        }
        for nic in &self.nics {
            if nic.kind == LinkKind::Wireless && !ordered.contains(&nic.name) {
                ordered.push(nic.name.clone());
            }
        }
        for name in &self.route_precedence {
            if self.nics.iter().any(|nic| nic.name == *name) && !ordered.contains(name) {
                ordered.push(name.clone());
            }
        }
        self.route_precedence = ordered;
    }

    pub fn nic(&self, name: &str) -> Option<&NicConfig> {
        self.nics.iter().find(|nic| nic.name == name)
    }

    pub fn nic_mut(&mut self, name: &str) -> Option<&mut NicConfig> {
        self.nics.iter_mut().find(|nic| nic.name == name)
    }

    pub fn set_route_precedence(&mut self, names: &[String]) -> Result<(), String> {
        for name in names {
            if !self.nics.iter().any(|nic| nic.name == *name) {
                return Err(format!("unknown network interface '{name}'"));
            }
        }
        if names.len() != self.nics.len() || names.iter().any(|name| !self.nics.iter().any(|nic| nic.name == *name)) {
            return Err("route precedence must list every interface exactly once".to_owned());
        }
        let mut seen = std::collections::BTreeSet::new();
        for name in names {
            if !seen.insert(name.clone()) {
                return Err(format!("route precedence repeats interface '{name}'"));
            }
        }
        self.route_precedence = names.to_vec();
        Ok(())
    }

    pub fn move_nic_higher(&mut self, name: &str) -> bool {
        let Some(index) = self.route_precedence.iter().position(|item| item == name) else {
            return false;
        };
        if index == 0 {
            return false;
        }
        self.route_precedence.swap(index - 1, index);
        true
    }

    pub fn move_nic_lower(&mut self, name: &str) -> bool {
        let Some(index) = self.route_precedence.iter().position(|item| item == name) else {
            return false;
        };
        if index + 1 >= self.route_precedence.len() {
            return false;
        }
        self.route_precedence.swap(index, index + 1);
        true
    }

    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for nic in &self.nics {
            if nic.name.trim().is_empty()
                || nic.name.bytes().any(|byte| byte < 0x20 || byte == 0x7f || byte == b'/')
            {
                errors.push("network interface name is empty or invalid".to_owned());
            }
            if !seen.insert(nic.name.clone()) {
                errors.push(format!("duplicate network interface '{}'", nic.name));
            }
            if let Ipv4Mode::Static { address, gateway, dns } = &nic.ipv4 {
                if address.trim().is_empty()
                    || address.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
                {
                    errors.push(format!(
                        "interface {} static IPv4 address must be non-empty",
                        nic.name
                    ));
                }
                if gateway
                    .as_deref()
                    .is_some_and(|value| value.trim().is_empty() || value.bytes().any(|b| b < 0x20))
                {
                    errors.push(format!("interface {} has an invalid IPv4 gateway", nic.name));
                }
                for server in dns {
                    if server.trim().is_empty() || server.bytes().any(|b| b < 0x20) {
                        errors.push(format!("interface {} has an invalid DNS server", nic.name));
                    }
                }
            }
            if let Some(wifi) = &nic.wifi
                && wifi.selected
            {
                if wifi.ssid.trim().is_empty() {
                    errors.push(format!("interface {} selected Wi-Fi SSID is empty", nic.name));
                }
                if wifi.security.requires_password() {
                    let has_password = wifi.password.as_ref().is_some_and(|secret| !secret.is_empty());
                    if !has_password {
                        errors.push(format!(
                            "interface {} Wi-Fi '{}' requires a password",
                            nic.name, wifi.ssid
                        ));
                    }
                    if wifi.password.as_ref().is_some_and(|secret| secret.len() > 63 && secret.len() != 64) {
                        errors.push(format!(
                            "interface {} Wi-Fi password must be 8..=63 bytes or 64 hex",
                            nic.name
                        ));
                    }
                } else if wifi.password.as_ref().is_some_and(|secret| !secret.is_empty()) {
                    errors.push(format!(
                        "interface {} open Wi-Fi must not carry a password",
                        nic.name
                    ));
                }
            }
        }
        for name in &self.route_precedence {
            if !seen.contains(name) {
                errors.push(format!("route precedence names unknown interface '{name}'"));
            }
        }
        for server in &self.nameservers {
            if server.trim().is_empty() || server.bytes().any(|b| b < 0x20) {
                errors.push("nameserver entry is empty or contains control bytes".to_owned());
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    /// Remove every Wi-Fi password before persisting any non-secret preview.
    pub fn redacted_summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for nic in &self.nics {
            let mut line = format!(
                "{} {} {} link={} ipv4={} ipv6_slaac={} ipv6_ra={}",
                nic.name,
                nic.kind.as_str(),
                nic.mac,
                if nic.link_up { "up" } else { "down" },
                nic.ipv4.mode_label(),
                nic.ipv6_slaac,
                nic.ipv6_ra
            );
            if let Some(wifi) = &nic.wifi
                && wifi.selected
            {
                line.push_str(&format!(" wifi={} ({}) password=<redacted>", wifi.ssid, wifi.security.as_str()));
            }
            lines.push(line);
        }
        lines
    }
}

/// Networking controller integration seam (Agent G provides the real
/// implementation using the existing multi-NIC/Wi-Fi stack).
pub trait NetworkIntegration {
    fn scan_wifi(&mut self, interface: &str) -> Result<Vec<WifiScanEntry>, String>;
    fn check_connectivity(&mut self, state: &NetworkState) -> Result<ConnectivityStatus, String>;
    fn apply(&mut self, state: &NetworkState) -> Result<(), String>;

    /// Seal Wi-Fi/user secrets into the new user's vault/factotum state.
    fn seal_secrets(
        &mut self,
        _state: &NetworkState,
        _secrets: &WizardSecrets,
        _stage_dir: &Path,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlacementGeometryMode {
    Normalized,
    Pixels,
}

impl PlacementGeometryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normalized => "normalized",
            Self::Pixels => "pixels",
        }
    }
}

/// Normalized percentages (0..=100) or explicit pixel geometry.  Normalized
/// mode is the default; the layout editor can switch an individual window to
/// explicit pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlacementGeometry {
    Normalized { x_pct: u8, y_pct: u8, width_pct: u8, height_pct: u8 },
    Pixels { x: i64, y: i64, width: i64, height: i64 },
}

impl PlacementGeometry {
    pub fn mode(&self) -> PlacementGeometryMode {
        match self {
            Self::Normalized { .. } => PlacementGeometryMode::Normalized,
            Self::Pixels { .. } => PlacementGeometryMode::Pixels,
        }
    }
}

/// Pure placement model for one auto-start window, compatible with the D2
/// mock-rio layout editor and `services.desktop.startupWindows`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupPlacement {
    pub app_id: Option<String>,
    pub command: String,
    pub label: Option<String>,
    pub workspace: i64,
    pub z_order: u32,
    pub geometry: PlacementGeometry,
}

impl StartupPlacement {
    pub fn new(
        app_id: Option<String>,
        command: impl Into<String>,
        label: Option<String>,
        workspace: i64,
        geometry: PlacementGeometry,
    ) -> Self {
        Self {
            app_id,
            command: command.into(),
            label,
            workspace,
            z_order: 0,
            geometry,
        }
    }

    pub fn normalized(
        app_id: Option<String>,
        command: impl Into<String>,
        label: Option<String>,
        workspace: i64,
        x_pct: u8,
        y_pct: u8,
        width_pct: u8,
        height_pct: u8,
    ) -> Self {
        Self::new(
            app_id,
            command,
            label,
            workspace,
            PlacementGeometry::Normalized { x_pct, y_pct, width_pct, height_pct },
        )
    }

    pub fn pixels(
        app_id: Option<String>,
        command: impl Into<String>,
        label: Option<String>,
        workspace: i64,
        x: i64,
        y: i64,
        width: i64,
        height: i64,
    ) -> Self {
        Self::new(app_id, command, label, workspace, PlacementGeometry::Pixels { x, y, width, height })
    }

    pub fn set_workspace(&mut self, workspace: i64) -> Result<(), String> {
        if !(0..=64).contains(&workspace) {
            return Err(format!("workspace {workspace} is outside 0..=64"));
        }
        self.workspace = workspace;
        Ok(())
    }

    pub fn set_z_order(&mut self, z_order: u32) {
        self.z_order = z_order;
    }

    /// Move by a delta in the placement's current coordinate units.
    pub fn move_by(&mut self, dx: i64, dy: i64) {
        match &mut self.geometry {
            PlacementGeometry::Normalized { x_pct, y_pct, width_pct, height_pct } => {
                let max_x = 100i64 - (*width_pct).max(1) as i64;
                let max_y = 100i64 - (*height_pct).max(1) as i64;
                *x_pct = ((*x_pct as i64 + dx).clamp(0, max_x.max(0))) as u8;
                *y_pct = ((*y_pct as i64 + dy).clamp(0, max_y.max(0))) as u8;
            }
            PlacementGeometry::Pixels { x, y, .. } => {
                *x = x.saturating_add(dx);
                *y = y.saturating_add(dy);
            }
        }
    }

    /// Resize by a delta in the placement's current coordinate units.
    pub fn resize_by(&mut self, dw: i64, dh: i64) {
        match &mut self.geometry {
            PlacementGeometry::Normalized { x_pct, y_pct, width_pct, height_pct } => {
                *width_pct = ((*width_pct as i64 + dw).clamp(1, 100)) as u8;
                *height_pct = ((*height_pct as i64 + dh).clamp(1, 100)) as u8;
                if *x_pct as i64 + *width_pct as i64 > 100 {
                    *x_pct = 100 - *width_pct;
                }
                if *y_pct as i64 + *height_pct as i64 > 100 {
                    *y_pct = 100 - *height_pct;
                }
            }
            PlacementGeometry::Pixels { width, height, .. } => {
                *width = width.saturating_add(dw).max(1);
                *height = height.saturating_add(dh).max(1);
            }
        }
    }

    /// Clamp so every window remains on-screen and usable at a display size.
    pub fn clamp_to_bounds(&mut self, display_width: i64, display_height: i64) {
        let display_width = display_width.max(1);
        let display_height = display_height.max(1);
        match &mut self.geometry {
            PlacementGeometry::Normalized { x_pct, y_pct, width_pct, height_pct } => {
                *width_pct = (*width_pct).clamp(1, 100);
                *height_pct = (*height_pct).clamp(1, 100);
                let max_x = 100i64.saturating_sub(*width_pct as i64);
                let max_y = 100i64.saturating_sub(*height_pct as i64);
                *x_pct = ((*x_pct as i64).clamp(0, max_x)) as u8;
                *y_pct = ((*y_pct as i64).clamp(0, max_y)) as u8;
            }
            PlacementGeometry::Pixels { x, y, width, height } => {
                *width = (*width).clamp(1, display_width);
                *height = (*height).clamp(1, display_height);
                let max_x = display_width - *width;
                let max_y = display_height - *height;
                *x = (*x).clamp(0, max_x);
                *y = (*y).clamp(0, max_y);
            }
        }
    }

    /// Resolve this placement to schema `startupWindows` geometry.
    pub fn to_startup_geometry(&self) -> (GeometryValue, GeometryValue, GeometryValue, GeometryValue) {
        match &self.geometry {
            PlacementGeometry::Normalized { x_pct, y_pct, width_pct, height_pct } => (
                GeometryValue::Text(format!("{x_pct}%")),
                GeometryValue::Text(format!("{y_pct}%")),
                GeometryValue::Text(format!("{}%", (*width_pct).max(1))),
                GeometryValue::Text(format!("{}%", (*height_pct).max(1))),
            ),
            PlacementGeometry::Pixels { x, y, width, height } => (
                GeometryValue::Px(*x),
                GeometryValue::Px(*y),
                GeometryValue::Px((*width).max(1)),
                GeometryValue::Px((*height).max(1)),
            ),
        }
    }

    pub fn to_startup_window(&self) -> Result<StartupWindow, String> {
        let (x, y, width, height) = self.to_startup_geometry();
        let window = StartupWindow {
            command: self.command.clone(),
            x,
            y,
            width,
            height,
            label: self.label.clone(),
            workspace: self.workspace,
        };
        r9_desktop_config::validate_startup_windows(std::slice::from_ref(&window))
            .map_err(|error| error.to_string())?;
        Ok(window)
    }

    /// Validate labels/commands/workspace independent of display bounds.
    pub fn validate(&self) -> Result<(), String> {
        self.to_startup_window().map(|_| ())
    }

    /// Pixel rectangle for preview rendering at the target display size.
    pub fn preview_rect(&self, display_width: i64, display_height: i64) -> (i64, i64, i64, i64) {
        match &self.geometry {
            PlacementGeometry::Normalized { x_pct, y_pct, width_pct, height_pct } => {
                let x = display_width * (*x_pct as i64) / 100;
                let y = display_height * (*y_pct as i64) / 100;
                let width = display_width * (*width_pct).max(1) as i64 / 100;
                let height = display_height * (*height_pct).max(1) as i64 / 100;
                (x, y, width.max(1), height.max(1))
            }
            PlacementGeometry::Pixels { x, y, width, height } => {
                (*x, *y, (*width).max(1), (*height).max(1))
            }
        }
    }
}

pub const DISPLAY_PRESETS: &[(u32, u32, &str)] = &[
    (1280, 720, "720p"),
    (1920, 1080, "1080p"),
    (2560, 1440, "1440p"),
    (3840, 2160, "4K"),
];

/// Appearance/desktop settings generated from the desktop schema.  Enable
/// flags that are also contributors (`desktop-bar`, `desktop-plumber`,
/// `desktop-fbcons`, `desktop-export-rio`) live in `enabled_contributors`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopUiState {
    pub settings: r9_desktop_config::DesktopSettings,
    pub bar: DesktopBarSpec,
    pub vdbar_enable: bool,
    pub local_workspaces: u32,
    pub auto_launch: Vec<String>,
    pub fbcons_font: Option<String>,
    pub window_manager: String,
}

impl Default for DesktopUiState {
    fn default() -> Self {
        Self {
            settings: r9_desktop_config::DesktopSettings::default(),
            bar: DesktopBarSpec {
                enable: false,
                position: "br".to_owned(),
                separator: " | ".to_owned(),
                width: 0,
                date_format: "%Y-%m-%d %H:%M".to_owned(),
                show_sysstat: true,
                show_swap: true,
            },
            vdbar_enable: true,
            local_workspaces: 4,
            auto_launch: vec!["acme".to_owned()],
            fbcons_font: None,
            window_manager: "rio-gpui".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageSource {
    LocalCatalog,
    RemoteSignedIndex { endpoint: String },
}

impl Default for PackageSource {
    fn default() -> Self {
        Self::LocalCatalog
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageSourceState {
    pub source: PackageSource,
    /// `system.pkgIndex` value emitted when supplied.
    pub index_path: Option<String>,
    /// `system.pkgIndexPubkey` value emitted when supplied.
    pub pubkey_hex: Option<String>,
    pub verified: bool,
}

impl Default for PackageSourceState {
    fn default() -> Self {
        Self {
            source: PackageSource::LocalCatalog,
            index_path: None,
            pubkey_hex: None,
            verified: false,
        }
    }
}

/// Complete review data for step 8/9.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopChange {
    pub option_path: String,
    pub value: String,
    pub default_value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupItem {
    pub target: String,
    pub kind: &'static str,
    pub preserved: bool,
    pub reason: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageReview {
    pub target_disk: Option<String>,
    pub disk_model: Option<String>,
    pub layout: Vec<(String, u64, u64)>,
    pub ephemeral_diskless: bool,
    pub preserves_installer_generation: bool,
    pub new_generation_id: String,
    pub default_boot_generation: String,
    pub cleanup: Vec<CleanupItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallReview {
    pub topology: String,
    pub sysname: String,
    pub domain: String,
    pub enabled_contributors: Vec<String>,
    pub explicit_packages: Vec<String>,
    pub inherited_packages: Vec<String>,
    pub effective_packages: Vec<String>,
    pub explicit_source_trees: Vec<String>,
    pub inherited_source_trees: Vec<String>,
    pub effective_source_trees: Vec<String>,
    pub desktop_changes: Vec<DesktopChange>,
    pub startup_windows: Vec<StartupWindow>,
    pub first_user: FirstUserConfig,
    pub hardware_nix: String,
    pub configuration_nix: String,
    pub secrets_absent_from_nix: bool,
    pub storage: StorageReview,
    pub package_closure: crate::catalog::PackageClosure,
}
