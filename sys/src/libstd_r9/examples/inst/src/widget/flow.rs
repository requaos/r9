#![forbid(unsafe_code)]

//! Shared nine-step wizard frontend state.
//!
//! Until Agent B's extended `WizardCore` lands, this module owns the new
//! user/network/desktop/catalog/confirmation state and mirrors the fields the
//! current core already has (`sysname`, `domain`, `topology`, `roles`, disk,
//! and generated Nix buffers).  The adapter methods in [`FlowState`] are the
//! seam Wave 2 replaces with direct `WizardCore` fields/methods.
//!
//! Wave-2 reconciliation contract:
//! - The frozen nine-step order lives in [`Page`] (aliased as
//!   [`WizardStep`]): Welcome, Identity, UserNetwork, Desktop, Services,
//!   Packages, AutoStart, Review, Commit with `ALL.len() == 9`.
//! - Existing core fields consumed: `step`, `hw.{arch,disks,nics,...}`,
//!   `stage_dir`, `topology`, `sysname`, `domain`, `unlock_policy`,
//!   `root_ca_pub_hex`, `join_endpoints`, `join_method`,
//!   `requested_groups`, `roles`, `selected_disk_idx`, `ephemeral_diskless`,
//!   `hardware_nix_buf`, `config_nix_buf`, `user_customized_nix`,
//!   `last_validation`; methods `new`, `build_draft_spec`,
//!   `apply_topology_preset`, `regenerate_or_patch_nix`, `revalidate_buffers`,
//!   `write_stage_files`, `planned_partitions`, `active_disk`,
//!   `role_warnings`.
//! - New core state expected in Wave 2 is represented here by `FlowState`:
//!   first-user secrets, per-NIC/Wi-Fi/connectivity, desktop `RawDesktopSettings`
//!   + `DesktopSettings` + rio controls, catalog selection sets and
//!   provenance/cascade methods, auto-start apps/startup windows, re-entry
//!   marker, destructive confirmation checkboxes/phrase, and apply status.
//!   Secrets are `SecretString` (masked Display/Debug, zeroed on drop) and
//!   never enter Nix, previews, status text, or URLs.

use std::collections::{BTreeMap, BTreeSet};

use r9_nixcfg::NixValue;
use r9_nixcfg::emit_configuration_nix;
use r9_nixcfg::pkgs::{CATALOG, allowed_in_layer};
use r9_nixcfg::r9_desktop_config::{
    ColorRole, DesktopSettings, RawDesktopSettings, RawScrollStep, StartupWindow, validate,
    validate_startup_windows,
};
use r9_nixcfg::schema::{
    DesktopRole, EnrollmentMethod, UnlockPolicy, desktop_customization_leaves,
};

use crate::wizard::{
    ProbedNic, RoleToggles, SasFingerprint, TopologyChoice, WizardCore, WizardStep as CoreStep,
    compute_sas_fingerprint,
};

use super::editor::EditorApp;
use super::text::SecretString;

/// Frozen nine-step wizard flow used by both frontends.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub enum Page {
    Welcome,
    Identity,
    UserNetwork,
    Desktop,
    Services,
    Packages,
    AutoStart,
    Review,
    Commit,
}

/// Frozen nine-step name used by the provisioning plan; aliases [`Page`].
pub type WizardStep = Page;

impl Page {
    pub const ALL: [Page; 9] = [
        Page::Welcome,
        Page::Identity,
        Page::UserNetwork,
        Page::Desktop,
        Page::Services,
        Page::Packages,
        Page::AutoStart,
        Page::Review,
        Page::Commit,
    ];

    pub fn index(self) -> usize {
        Page::ALL.iter().position(|page| *page == self).unwrap_or(0)
    }

    pub fn short_title(self) -> &'static str {
        match self {
            Self::Welcome => "Welcome",
            Self::Identity => "Identity",
            Self::UserNetwork => "User & Network",
            Self::Desktop => "Desktop",
            Self::Services => "Services",
            Self::Packages => "Packages",
            Self::AutoStart => "Auto-start",
            Self::Review => "Review",
            Self::Commit => "Confirm & Apply",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Welcome => "1. Welcome & reset warning",
            Self::Identity => "2. Node identity & domain topology",
            Self::UserNetwork => "3. First user & networking",
            Self::Desktop => "4. Desktop appearance & rio",
            Self::Services => "5. Services",
            Self::Packages => "6. Packages & dependency inheritance",
            Self::AutoStart => "7. Auto-start & positions",
            Self::Review => "8. Storage, generation & Nix review",
            Self::Commit => "9. Destructive confirmation & apply",
        }
    }

    pub fn next(self) -> Self {
        let index = self.index();
        Self::ALL[(index + 1).min(Self::ALL.len() - 1)]
    }

    pub fn prev(self) -> Self {
        let index = self.index();
        Self::ALL[index.saturating_sub(1)]
    }

    /// Map the core's nine-step enum into the frontend page.
    pub fn from_core_step(step: CoreStep) -> Self {
        match step {
            CoreStep::Welcome => Page::Welcome,
            CoreStep::Identity => Page::Identity,
            CoreStep::UserNetwork => Page::UserNetwork,
            CoreStep::Desktop => Page::Desktop,
            CoreStep::Services => Page::Services,
            CoreStep::Packages => Page::Packages,
            CoreStep::AutoStart => Page::AutoStart,
            CoreStep::Review => Page::Review,
            CoreStep::Commit => Page::Commit,
        }
    }

    pub fn to_core_step(self) -> CoreStep {
        match self {
            Page::Welcome => CoreStep::Welcome,
            Page::Identity => CoreStep::Identity,
            Page::UserNetwork => CoreStep::UserNetwork,
            Page::Desktop => CoreStep::Desktop,
            Page::Services => CoreStep::Services,
            Page::Packages => CoreStep::Packages,
            Page::AutoStart => CoreStep::AutoStart,
            Page::Review => CoreStep::Review,
            Page::Commit => CoreStep::Commit,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceEntry {
    pub id: String,
    pub option_path: String,
    pub name: String,
    pub description: String,
    pub arches: Vec<String>,
    pub required_packages: Vec<String>,
    pub required_sources: Vec<String>,
}

impl ServiceEntry {
    pub fn new(
        id: &str,
        option_path: &str,
        description: &str,
        required_packages: &[&str],
        required_sources: &[&str],
    ) -> Self {
        Self {
            id: id.to_owned(),
            option_path: option_path.to_owned(),
            name: id.to_owned(),
            description: description.to_owned(),
            arches: vec!["x86_64".to_owned(), "aarch64".to_owned()],
            required_packages: required_packages.iter().map(|name| (*name).to_owned()).collect(),
            required_sources: required_sources.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    pub fn supports_arch(&self, arch: &str) -> bool {
        self.arches.iter().any(|candidate| candidate == arch || candidate == "any")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageEntry {
    pub id: String,
    pub description: String,
    pub source_tree: bool,
    pub arches: Vec<String>,
}

impl PackageEntry {
    pub fn new(id: impl Into<String>, description: impl Into<String>, source_tree: bool) -> Self {
        Self {
            id: id.into(),
            description: description.into(),
            source_tree,
            arches: vec!["x86_64".to_owned(), "aarch64".to_owned()],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontendCatalog {
    pub services: Vec<ServiceEntry>,
    pub packages: Vec<PackageEntry>,
}

impl FrontendCatalog {
    pub fn new(services: Vec<ServiceEntry>, packages: Vec<PackageEntry>) -> Self {
        Self { services, packages }
    }

    /// Presentation fallback built from `r9_nixcfg::pkgs::CATALOG` plus the
    /// documented service roles.  Wave 2 swaps this for Agent B's shared
    /// authoritative catalog adapter.
    pub fn builtin() -> Self {
        let services = vec![
            ServiceEntry::new(
                "desktop",
                "services.desktop.enable",
                "rio + vdbar + acme desktop session and desktop assets",
                &[
                    "rio", "acme", "sam", "plumber", "plumb", "stats", "clock", "winwatch",
                    "colors", "bar", "paint", "netmgr", "vwhois", "webfs", "audiomux",
                ],
                &["r9-fonts"],
            ),
            ServiceEntry::new(
                "cpusrv",
                "services.cpu.enable",
                "cpusrv exportfs compute worker with migration endpoints",
                &["cpusrv", "exportfs", "beacon", "migd", "migctl"],
                &[],
            ),
            ServiceEntry::new(
                "discover",
                "mesh.discover.enable",
                "mesh discovery daemon and shared beacons",
                &["discover", "beacon"],
                &[],
            ),
            ServiceEntry::new(
                "crlsync",
                "services.crlsync.enable",
                "joined-domain CRL synchronisation",
                &["crlsync"],
                &[],
            ),
            ServiceEntry::new(
                "plumber",
                "services.desktop.plumber.enable",
                "Plumber rule engine for desktop and enrollment",
                &["plumber", "plumb"],
                &[],
            ),
            ServiceEntry::new(
                "bar",
                "services.desktop.bar.enable",
                "rio desktop bar and status modules",
                &["bar"],
                &[],
            ),
            ServiceEntry::new(
                "audio",
                "services.audio.enable",
                "audiomux sink mixer and optional audio export",
                &["audiomux"],
                &[],
            ),
            ServiceEntry::new(
                "webfs",
                "services.webfs.enable",
                "webfs HTTP/HTTPS file service",
                &["webfs"],
                &[],
            ),
            ServiceEntry::new(
                "upas",
                "services.upas.enable",
                "upas mail delivery and upas-tools",
                &["upas", "upas-tools"],
                &[],
            ),
            ServiceEntry::new(
                "fossil",
                "services.fossil.enable",
                "Fossil snapshot file server",
                &["fossilsrv"],
                &[],
            ),
            ServiceEntry::new(
                "venti",
                "services.venti.enable",
                "Venti immutable BLAKE3 content store",
                &["ventisrv"],
                &[],
            ),
            ServiceEntry::new(
                "gpu",
                "services.gpu.enable",
                "GPU/Quake-style #G Venus desktop and r9-infer inference",
                &["r9-infer"],
                &[],
            ),
            ServiceEntry::new(
                "migration",
                "services.cpu.migration.enable",
                "CPU live migration daemon and control tooling",
                &["migd", "migctl"],
                &[],
            ),
            ServiceEntry::new(
                "enrollment",
                "services.dmz.enrollEnable",
                "Subordinate enrollment authority and offline bundles",
                &["enrollsrv", "domctl", "enroll"],
                &[],
            ),
            ServiceEntry::new(
                "r9sl",
                "services.r9sl.enable",
                "Wayland microVM support (#V) and waybridge",
                &["r9sl"],
                &[],
            ),
        ];
        let packages = CATALOG
            .iter()
            .map(|record| {
                let source_tree = record.allowed_layers == ["source"];
                let description = package_description(record.name);
                PackageEntry::new(record.name, description, source_tree)
            })
            .collect();
        Self { services, packages }
    }

    pub fn service(&self, id: &str) -> Option<&ServiceEntry> {
        self.services.iter().find(|service| service.id == id)
    }

    pub fn package(&self, id: &str) -> Option<&PackageEntry> {
        self.packages.iter().find(|package| package.id == id)
    }

    pub fn has_package(&self, id: &str) -> bool {
        self.package(id).is_some()
    }

    pub fn autostart_apps(&self) -> Vec<AutoStartApp> {
        const APPS: &[(&str, &str, &str, &str)] = &[
            ("acme", "acme", "acme", "Acme text editor and shell"),
            ("sam", "sam", "sam", "sam text editor"),
            ("stats", "stats", "stats", "system statistics window"),
            ("clock", "clock", "clock", "analog clock"),
            ("winwatch", "winwatch", "winwatch", "window list"),
            ("colors", "colors", "colors", "color palette viewer"),
            ("paint", "paint", "paint", "bitmap paint"),
            ("netmgr", "netmgr", "netmgr", "network manager"),
        ];
        APPS.iter()
            .filter(|(_, _, package, _)| self.has_package(package))
            .map(|(id, name, package, description)| AutoStartApp {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                command: (*name).to_owned(),
                package: (*package).to_owned(),
                description: (*description).to_owned(),
            })
            .collect()
    }
}

fn package_description(name: &str) -> String {
    match name {
        "rio" => "rio window manager and wsys".to_owned(),
        "acme" => "acme editor".to_owned(),
        "sam" => "sam editor".to_owned(),
        "plumber" => "plumber rule engine".to_owned(),
        "cpusrv" => "CPU export server".to_owned(),
        "ventisrv" => "Venti content-addressed store".to_owned(),
        "fossilsrv" => "Fossil snapshot file server".to_owned(),
        "migd" | "migctl" => "live CPU migration".to_owned(),
        "discover" | "beacon" => "mesh discovery and beaconing".to_owned(),
        "enrollsrv" | "enroll" | "domctl" => "enrollment and domain tooling".to_owned(),
        "r9-infer" => "GPU inference daemon".to_owned(),
        "r9-fonts" | "r9-nerd-fonts" | "r9-wallpapers" => "desktop source/assets tree".to_owned(),
        "inst" => "first-boot installer".to_owned(),
        "r9-rebuild" => "generation builder and activation".to_owned(),
        other => format!("r9pkgs package {other}"),
    }
}

impl Default for FrontendCatalog {
    fn default() -> Self {
        Self::builtin()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PackageProvenance {
    Explicit,
    Inherited,
    ExplicitAndInherited,
}

impl PackageProvenance {
    pub fn label(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Inherited => "inherited",
            Self::ExplicitAndInherited => "explicit+inherited",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageRow {
    pub id: String,
    pub selected: bool,
    pub provenance: Option<PackageProvenance>,
    pub required_by: Vec<String>,
    pub source_tree: bool,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRow {
    pub id: String,
    pub name: String,
    pub selected: bool,
    pub description: String,
    pub arches: String,
    pub required_summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageSelection {
    pub enabled_services: BTreeSet<String>,
    pub explicit_packages: BTreeSet<String>,
    pub explicit_sources: BTreeSet<String>,
}

impl PackageSelection {
    pub fn enable_service(&mut self, id: &str) {
        self.enabled_services.insert(id.to_owned());
    }

    pub fn disable_service(&mut self, id: &str) {
        self.enabled_services.remove(id);
    }

    pub fn is_service_enabled(&self, id: &str) -> bool {
        self.enabled_services.contains(id)
    }

    pub fn inherited_packages(&self, catalog: &FrontendCatalog) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for service in &catalog.services {
            if self.enabled_services.contains(&service.id) {
                out.extend(service.required_packages.iter().cloned());
            }
        }
        out
    }

    pub fn inherited_sources(&self, catalog: &FrontendCatalog) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for service in &catalog.services {
            if self.enabled_services.contains(&service.id) {
                out.extend(service.required_sources.iter().cloned());
            }
        }
        out
    }

    pub fn effective_packages(&self, catalog: &FrontendCatalog) -> BTreeSet<String> {
        let mut out = self.inherited_packages(catalog);
        out.extend(self.explicit_packages.iter().cloned());
        out
    }

    pub fn effective_sources(&self, catalog: &FrontendCatalog) -> BTreeSet<String> {
        let mut out = self.inherited_sources(catalog);
        out.extend(self.explicit_sources.iter().cloned());
        out
    }

    pub fn required_by_package(&self, catalog: &FrontendCatalog, package: &str) -> Vec<String> {
        catalog
            .services
            .iter()
            .filter(|service| {
                self.enabled_services.contains(&service.id)
                    && service.required_packages.iter().any(|name| name == package)
            })
            .map(|service| service.name.clone())
            .collect()
    }

    pub fn required_by_source(&self, catalog: &FrontendCatalog, source: &str) -> Vec<String> {
        catalog
            .services
            .iter()
            .filter(|service| {
                self.enabled_services.contains(&service.id)
                    && service.required_sources.iter().any(|name| name == source)
            })
            .map(|service| service.name.clone())
            .collect()
    }

    pub fn required_service_ids_for_package(
        &self,
        catalog: &FrontendCatalog,
        package: &str,
    ) -> Vec<String> {
        catalog
            .services
            .iter()
            .filter(|service| {
                self.enabled_services.contains(&service.id)
                    && service.required_packages.iter().any(|name| name == package)
            })
            .map(|service| service.id.clone())
            .collect()
    }

    pub fn required_service_ids_for_source(
        &self,
        catalog: &FrontendCatalog,
        source: &str,
    ) -> Vec<String> {
        catalog
            .services
            .iter()
            .filter(|service| {
                self.enabled_services.contains(&service.id)
                    && service.required_sources.iter().any(|name| name == source)
            })
            .map(|service| service.id.clone())
            .collect()
    }

    pub fn package_rows(&self, catalog: &FrontendCatalog) -> Vec<PackageRow> {
        let inherited = self.inherited_packages(catalog);
        let inherited_sources = self.inherited_sources(catalog);
        catalog
            .packages
            .iter()
            .map(|package| {
                let is_inherited = if package.source_tree {
                    inherited_sources.contains(&package.id)
                } else {
                    inherited.contains(&package.id)
                };
                let is_explicit = if package.source_tree {
                    self.explicit_sources.contains(&package.id)
                } else {
                    self.explicit_packages.contains(&package.id)
                };
                let provenance = match (is_explicit, is_inherited) {
                    (true, true) => Some(PackageProvenance::ExplicitAndInherited),
                    (true, false) => Some(PackageProvenance::Explicit),
                    (false, true) => Some(PackageProvenance::Inherited),
                    (false, false) => None,
                };
                let required_by = if package.source_tree {
                    self.required_by_source(catalog, &package.id)
                } else {
                    self.required_by_package(catalog, &package.id)
                };
                PackageRow {
                    id: package.id.clone(),
                    selected: is_explicit || is_inherited,
                    provenance,
                    required_by,
                    source_tree: package.source_tree,
                    description: package.description.clone(),
                }
            })
            .collect()
    }

    pub fn service_rows(&self, catalog: &FrontendCatalog) -> Vec<ServiceRow> {
        catalog
            .services
            .iter()
            .map(|service| ServiceRow {
                id: service.id.clone(),
                name: service.name.clone(),
                selected: self.enabled_services.contains(&service.id),
                description: service.description.clone(),
                arches: service.arches.join("/"),
                required_summary: {
                    let mut parts = service.required_packages.clone();
                    parts.extend(service.required_sources.iter().cloned());
                    parts.join(", ")
                },
            })
            .collect()
    }

    pub fn validate(&self, catalog: &FrontendCatalog) -> Result<(), String> {
        let packages = self.effective_packages(catalog);
        let sources = self.effective_sources(catalog);
        for service in &catalog.services {
            if !self.enabled_services.contains(&service.id) {
                continue;
            }
            for required in &service.required_packages {
                if !packages.contains(required) {
                    return Err(format!(
                        "service {} requires missing package {required}",
                        service.id
                    ));
                }
            }
            for required in &service.required_sources {
                if !sources.contains(required) {
                    return Err(format!(
                        "service {} requires missing source tree {required}",
                        service.id
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyDialog {
    pub package_id: String,
    pub source_tree: bool,
    pub affected_services: Vec<String>,
    pub affected_service_ids: Vec<String>,
    pub affected_autostart: Vec<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CascadeOutcome {
    pub package_id: String,
    pub removed_services: Vec<String>,
    pub removed_autostart: Vec<String>,
}

pub fn join_with_and(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => {
            let mut out = head.join(", ");
            out.push_str(" and ");
            out.push_str(last);
            out
        }
    }
}

pub fn dependency_message(
    package: &str,
    services: &[String],
    autostart: &[String],
    source_tree: bool,
) -> String {
    let noun = if source_tree { "source tree" } else { "program" };
    if !services.is_empty() {
        let mut message = format!(
            "Deselecting this {noun} also deselects services {}. ",
            join_with_and(services)
        );
        if !autostart.is_empty() {
            message.push_str(&format!(
                "This also removes auto-start apps {}. ",
                join_with_and(autostart)
            ));
        }
        message.push_str("Continue?");
        message
    } else if !autostart.is_empty() {
        format!(
            "Deselecting this {noun} ({package}) also removes auto-start apps {}. Continue?",
            join_with_and(autostart)
        )
    } else {
        format!("Deselect {noun} {package}? Continue?")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoStartApp {
    pub id: String,
    pub name: String,
    pub command: String,
    pub package: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WifiSecurity {
    Open,
    Wpa2,
    Wpa3,
    Wpa2Wpa3,
    Wep,
}

impl WifiSecurity {
    pub const ALL: [WifiSecurity; 5] = [
        WifiSecurity::Open,
        WifiSecurity::Wpa2,
        WifiSecurity::Wpa3,
        WifiSecurity::Wpa2Wpa3,
        WifiSecurity::Wep,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Wpa2 => "wpa2",
            Self::Wpa3 => "wpa3",
            Self::Wpa2Wpa3 => "wpa2/wpa3",
            Self::Wep => "wep",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.to_ascii_lowercase().as_str() {
            "open" | "none" => Self::Open,
            "wpa2" => Self::Wpa2,
            "wpa3" => Self::Wpa3,
            "wpa2/wpa3" | "wpa2-wpa3" | "sae" => Self::Wpa2Wpa3,
            "wep" => Self::Wep,
            _ => Self::Wpa2,
        }
    }

    pub fn needs_password(&self) -> bool {
        !matches!(self, Self::Open)
    }

    pub fn cycle(&self) -> Self {
        let index = Self::ALL.iter().position(|item| item == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()].clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub security: WifiSecurity,
    pub signal: u8,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ProbeState {
    Unknown,
    Ok,
    Failed,
}

impl ProbeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "not checked",
            Self::Ok => "OK",
            Self::Failed => "FAILED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectivityStatus {
    pub address: ProbeState,
    pub gateway: ProbeState,
    pub dns: ProbeState,
    pub package_source: ProbeState,
    pub detail: String,
}

impl Default for ConnectivityStatus {
    fn default() -> Self {
        Self {
            address: ProbeState::Unknown,
            gateway: ProbeState::Unknown,
            dns: ProbeState::Unknown,
            package_source: ProbeState::Unknown,
            detail: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NicConfig {
    pub name: String,
    pub mac: String,
    pub link_up: bool,
    pub wireless: bool,
    pub dhcp_v4: bool,
    pub ipv6_slaac: bool,
    pub static_mode: bool,
    pub address: String,
    pub gateway: String,
    pub dns: String,
}

impl NicConfig {
    fn from_probed(nic: &ProbedNic) -> Self {
        let lower = nic.name.to_ascii_lowercase();
        let wireless =
            lower.starts_with("wlan") || lower.starts_with("wifi") || lower.starts_with("wl");
        Self {
            name: nic.name.clone(),
            mac: nic.mac.clone(),
            link_up: nic.link_up,
            wireless,
            dhcp_v4: true,
            ipv6_slaac: true,
            static_mode: false,
            address: String::new(),
            gateway: String::new(),
            dns: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkSnapshot {
    pub nics: Vec<NicConfig>,
    pub wifi_ssid: String,
    pub wifi_security: WifiSecurity,
    pub remote_index: String,
}

pub trait NetworkProbe {
    fn scan_wifi(&mut self) -> Vec<WifiNetwork>;
    fn check_connectivity(&mut self, snapshot: &NetworkSnapshot) -> ConnectivityStatus;
}

/// Default probe: no live network controller in host tests.  Wave 2/G injects
/// the allocator's NIC/Wi-Fi controller here.
#[derive(Default)]
pub struct StubNetworkProbe {
    pub wifi: Vec<WifiNetwork>,
    pub connectivity: Option<ConnectivityStatus>,
    pub message: String,
}

impl NetworkProbe for StubNetworkProbe {
    fn scan_wifi(&mut self) -> Vec<WifiNetwork> {
        self.wifi.clone()
    }

    fn check_connectivity(&mut self, _snapshot: &NetworkSnapshot) -> ConnectivityStatus {
        self.connectivity.clone().unwrap_or(ConnectivityStatus {
            address: ProbeState::Failed,
            gateway: ProbeState::Failed,
            dns: ProbeState::Failed,
            package_source: ProbeState::Failed,
            detail: if self.message.is_empty() {
                "no network controller attached".to_owned()
            } else {
                self.message.clone()
            },
        })
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub enum FieldId {
    Sysname,
    Domain,
    Endpoint,
    BundlePath,
    Username,
    Uid,
    Password,
    PasswordConfirm,
    WifiSsid,
    WifiPassword,
    StaticAddress,
    StaticGateway,
    StaticDns,
    RemoteIndex,
    ErasePhrase,
}

impl FieldId {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sysname => "hostname",
            Self::Domain => "domain",
            Self::Endpoint => "authority endpoint",
            Self::BundlePath => "enrollment bundle/URI",
            Self::Username => "username",
            Self::Uid => "UID",
            Self::Password => "password",
            Self::PasswordConfirm => "confirm password",
            Self::WifiSsid => "Wi-Fi SSID",
            Self::WifiPassword => "Wi-Fi password",
            Self::StaticAddress => "static address (CIDR)",
            Self::StaticGateway => "static gateway",
            Self::StaticDns => "DNS servers",
            Self::RemoteIndex => "remote package index",
            Self::ErasePhrase => "type ERASE",
        }
    }

    pub fn is_secret(self) -> bool {
        matches!(self, Self::Password | Self::PasswordConfirm | Self::WifiPassword)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldBackup {
    Plain(String),
    Secret(SecretString),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopChange {
    pub path: String,
    pub old_value: String,
    pub new_value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopControlRow {
    pub path: String,
    pub label: String,
    pub value: String,
    pub kind: DesktopControlKind,
    pub changed: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DesktopControlKind {
    Bool,
    Int,
    Str,
    Enum(&'static [&'static str]),
    List,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopEdit {
    pub path: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RioControlRow {
    pub id: &'static str,
    pub label: String,
    pub value: String,
    pub changed: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PackageSource {
    Local,
    Remote,
}

impl PackageSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local catalog/cache",
            Self::Remote => "remote signed index",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Local => Self::Remote,
            Self::Remote => Self::Local,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyPhase {
    Idle,
    Validating,
    Staging,
    Ready,
    Failed(String),
}

impl Default for ApplyPhase {
    fn default() -> Self {
        Self::Idle
    }
}

pub struct FlowState {
    pub sysname: String,
    pub domain: String,
    pub topology: TopologyChoice,
    pub unlock_policy: UnlockPolicy,
    pub join_endpoints: Vec<String>,
    pub join_bundle_path: String,
    pub join_method: EnrollmentMethod,
    pub root_ca_pub_hex: Option<String>,
    pub requested_groups: Vec<String>,
    pub username: String,
    pub uid: String,
    pub password: SecretString,
    pub password_confirm: SecretString,
    pub nics: Vec<NicConfig>,
    pub selected_nic: usize,
    pub wifi_networks: Vec<WifiNetwork>,
    pub selected_wifi: Option<usize>,
    pub wifi_ssid: String,
    pub wifi_security: WifiSecurity,
    pub wifi_password: SecretString,
    pub wifi_scan_status: String,
    pub connectivity: ConnectivityStatus,
    pub package_source: PackageSource,
    pub remote_index: String,
    pub package_fetch_status: String,
    pub desktop_raw: RawDesktopSettings,
    pub desktop_settings: DesktopSettings,
    pub desktop_error: Option<String>,
    pub desktop_edit: Option<DesktopEdit>,
    pub desktop_edit_error: Option<String>,
    pub vdbar_enable: bool,
    pub local_workspaces: u32,
    pub bar_enable: bool,
    pub bar_position: String,
    pub auto_launch: Vec<String>,
    pub catalog: FrontendCatalog,
    pub selection: PackageSelection,
    pub autostart_selected: BTreeSet<String>,
    pub startup_windows: Vec<StartupWindow>,
    pub reentry: bool,
    pub confirm_checkbox: bool,
    pub erase_phrase: String,
    pub dialog: Option<DependencyDialog>,
    pub field_errors: BTreeMap<FieldId, String>,
    pub apply_notice: Option<String>,
}

impl FlowState {
    pub fn new(core: &WizardCore) -> Self {
        let draft = core.build_draft_spec();
        let desktop: DesktopRole = draft.services.desktop.clone();
        let raw = desktop.settings.to_raw();
        let settings = desktop.settings.clone();
        let catalog = FrontendCatalog::builtin();
        let mut selection = PackageSelection::default();
        initialize_selection(&mut selection, core, &draft, &catalog);
        let mut state = Self {
            sysname: core.sysname.clone(),
            domain: core.domain.clone(),
            topology: core.topology,
            unlock_policy: core.unlock_policy,
            join_endpoints: core.join_endpoints.clone(),
            join_bundle_path: String::new(),
            join_method: core.join_method.clone(),
            root_ca_pub_hex: core.root_ca_pub_hex.clone(),
            requested_groups: core.requested_groups.clone(),
            username: "glenda".to_owned(),
            uid: "1000".to_owned(),
            password: SecretString::default(),
            password_confirm: SecretString::default(),
            nics: core.hw.nics.iter().map(NicConfig::from_probed).collect(),
            selected_nic: 0,
            wifi_networks: Vec::new(),
            selected_wifi: None,
            wifi_ssid: String::new(),
            wifi_security: WifiSecurity::Wpa2,
            wifi_password: SecretString::default(),
            wifi_scan_status: "not scanned".to_owned(),
            connectivity: ConnectivityStatus::default(),
            package_source: PackageSource::Local,
            remote_index: String::new(),
            package_fetch_status: "local catalog ready".to_owned(),
            desktop_raw: raw,
            desktop_settings: settings,
            desktop_error: None,
            desktop_edit: None,
            desktop_edit_error: None,
            vdbar_enable: desktop.vdbar_enable,
            local_workspaces: desktop.local_workspaces,
            bar_enable: desktop.bar.enable,
            bar_position: desktop.bar.position.clone(),
            auto_launch: desktop.auto_launch.clone(),
            catalog,
            selection,
            autostart_selected: BTreeSet::new(),
            startup_windows: Vec::new(),
            reentry: false,
            confirm_checkbox: false,
            erase_phrase: String::new(),
            dialog: None,
            field_errors: BTreeMap::new(),
            apply_notice: None,
        };
        state.sync_autostart_windows();
        state.revalidate_fields();
        state
    }

    pub fn roles(&self) -> RoleToggles {
        let mut roles = RoleToggles::default();
        roles.venti = self.selection.is_service_enabled("venti");
        roles.fossil = self.selection.is_service_enabled("fossil");
        roles.cpu = self.selection.is_service_enabled("cpusrv");
        roles.gpu = self.selection.is_service_enabled("gpu");
        roles.desktop = self.selection.is_service_enabled("desktop");
        roles.audio_export = self.selection.is_service_enabled("audio");
        roles.r9sl = self.selection.is_service_enabled("r9sl");
        roles.dmz_enroll = self.selection.is_service_enabled("enrollment");
        roles
    }

    pub fn active_nic(&self) -> Option<&NicConfig> {
        self.nics.get(self.selected_nic.min(self.nics.len().saturating_sub(1)))
    }

    pub fn active_nic_mut(&mut self) -> Option<&mut NicConfig> {
        if self.nics.is_empty() {
            return None;
        }
        let index = self.selected_nic.min(self.nics.len() - 1);
        self.nics.get_mut(index)
    }

    pub fn topology_index(&self) -> usize {
        match self.topology {
            TopologyChoice::StandaloneFullNode => 0,
            TopologyChoice::CompanySeedDa => 1,
            TopologyChoice::JoinExistingDomain => 2,
        }
    }

    pub fn topology_choices() -> [TopologyChoice; 3] {
        [
            TopologyChoice::StandaloneFullNode,
            TopologyChoice::CompanySeedDa,
            TopologyChoice::JoinExistingDomain,
        ]
    }

    pub fn topology_label(choice: TopologyChoice) -> &'static str {
        match choice {
            TopologyChoice::StandaloneFullNode => "Create standalone domain",
            TopologyChoice::CompanySeedDa => "Create company/authority node (seed DA)",
            TopologyChoice::JoinExistingDomain => "Join an existing domain",
        }
    }

    pub fn cycle_topology(&mut self, core: &mut WizardCore) {
        let choices = Self::topology_choices();
        let index = choices.iter().position(|choice| *choice == self.topology).unwrap_or(0);
        let next = choices[(index + 1) % choices.len()];
        self.apply_topology(core, next);
    }

    pub fn apply_topology(&mut self, core: &mut WizardCore, choice: TopologyChoice) {
        self.topology = choice;
        core.apply_topology_preset(choice);
        self.sysname = core.sysname.clone();
        self.domain = core.domain.clone();
        self.unlock_policy = core.unlock_policy;
        self.root_ca_pub_hex = core.root_ca_pub_hex.clone();
        self.join_endpoints = core.join_endpoints.clone();
        self.join_method = core.join_method.clone();
        self.selection = PackageSelection::default();
        let draft = core.build_draft_spec();
        initialize_selection(&mut self.selection, core, &draft, &self.catalog);
        if !self.selection.is_service_enabled("desktop") {
            self.autostart_selected.clear();
            self.startup_windows.clear();
        } else {
            self.sync_autostart_windows();
        }
        self.revalidate_fields();
        self.sync_core(core);
    }

    pub fn join_method_options() -> [EnrollmentMethod; 3] {
        [
            EnrollmentMethod::InteractiveSas,
            EnrollmentMethod::OfflineBundle,
            EnrollmentMethod::TokenFile,
        ]
    }

    pub fn cycle_join_method(&self) -> EnrollmentMethod {
        let options = Self::join_method_options();
        let index = options.iter().position(|method| *method == self.join_method).unwrap_or(0);
        options[(index + 1) % options.len()].clone()
    }

    pub fn cycle_unlock_policy(&self) -> UnlockPolicy {
        match self.unlock_policy {
            UnlockPolicy::Passphrase => UnlockPolicy::PlatformSeed,
            UnlockPolicy::PlatformSeed => UnlockPolicy::Ephemeral,
            UnlockPolicy::Ephemeral => UnlockPolicy::DualOperator,
            UnlockPolicy::DualOperator => UnlockPolicy::Passphrase,
        }
    }

    pub fn sas(&self) -> SasFingerprint {
        let root = decode_hex_32(self.root_ca_pub_hex.as_deref().unwrap_or(""));
        let mut node = [0u8; 32];
        let mut hash = 2166136261u32;
        for byte in self.sysname.bytes().chain(b"r9 installer sas node".iter().copied()) {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(16777619);
        }
        for (index, slot) in node.iter_mut().enumerate() {
            hash ^= index as u32;
            hash = hash.wrapping_mul(16777619);
            *slot = (hash >> 24) as u8;
        }
        compute_sas_fingerprint(&self.domain, &root, &node, &node)
    }

    pub fn field_value_for_backup(&self, field: FieldId) -> FieldBackup {
        match field {
            FieldId::Password => FieldBackup::Secret(self.password.clone()),
            FieldId::PasswordConfirm => FieldBackup::Secret(self.password_confirm.clone()),
            FieldId::WifiPassword => FieldBackup::Secret(self.wifi_password.clone()),
            _ => FieldBackup::Plain(self.field_plain(field)),
        }
    }

    pub fn restore_field(&mut self, field: FieldId, backup: FieldBackup) {
        match (field, backup) {
            (FieldId::Password, FieldBackup::Secret(value)) => self.password = value,
            (FieldId::PasswordConfirm, FieldBackup::Secret(value)) => self.password_confirm = value,
            (FieldId::WifiPassword, FieldBackup::Secret(value)) => self.wifi_password = value,
            (_, FieldBackup::Plain(value)) => self.set_field_plain(field, &value),
            _ => {}
        }
        self.revalidate_fields();
    }

    pub fn field_plain(&self, field: FieldId) -> String {
        match field {
            FieldId::Sysname => self.sysname.clone(),
            FieldId::Domain => self.domain.clone(),
            FieldId::Endpoint => self.join_endpoints.first().cloned().unwrap_or_default(),
            FieldId::BundlePath => self.join_bundle_path.clone(),
            FieldId::Username => self.username.clone(),
            FieldId::Uid => self.uid.clone(),
            FieldId::WifiSsid => self.wifi_ssid.clone(),
            FieldId::StaticAddress => {
                self.active_nic().map(|nic| nic.address.clone()).unwrap_or_default()
            }
            FieldId::StaticGateway => {
                self.active_nic().map(|nic| nic.gateway.clone()).unwrap_or_default()
            }
            FieldId::StaticDns => self.active_nic().map(|nic| nic.dns.clone()).unwrap_or_default(),
            FieldId::RemoteIndex => self.remote_index.clone(),
            FieldId::ErasePhrase => self.erase_phrase.clone(),
            FieldId::Password | FieldId::PasswordConfirm | FieldId::WifiPassword => String::new(),
        }
    }

    /// Text safe to paint or log: secrets are always rendered as mask stars.
    pub fn field_visible(&self, field: FieldId) -> String {
        match field {
            FieldId::Password => self.password.masked(),
            FieldId::PasswordConfirm => self.password_confirm.masked(),
            FieldId::WifiPassword => self.wifi_password.masked(),
            _ => self.field_plain(field),
        }
    }

    pub fn field_char_len(&self, field: FieldId) -> usize {
        match field {
            FieldId::Password => self.password.char_len(),
            FieldId::PasswordConfirm => self.password_confirm.char_len(),
            FieldId::WifiPassword => self.wifi_password.char_len(),
            _ => self.field_plain(field).chars().count(),
        }
    }

    pub fn set_field_plain(&mut self, field: FieldId, value: &str) {
        match field {
            FieldId::Sysname => self.sysname = value.to_owned(),
            FieldId::Domain => self.domain = value.to_owned(),
            FieldId::Endpoint => {
                let trimmed = value.trim();
                self.join_endpoints =
                    if trimmed.is_empty() { Vec::new() } else { vec![trimmed.to_owned()] };
            }
            FieldId::BundlePath => self.join_bundle_path = value.to_owned(),
            FieldId::Username => self.username = value.to_owned(),
            FieldId::Uid => self.uid = value.to_owned(),
            FieldId::WifiSsid => self.wifi_ssid = value.to_owned(),
            FieldId::StaticAddress => {
                if let Some(nic) = self.active_nic_mut() {
                    nic.address = value.to_owned();
                }
            }
            FieldId::StaticGateway => {
                if let Some(nic) = self.active_nic_mut() {
                    nic.gateway = value.to_owned();
                }
            }
            FieldId::StaticDns => {
                if let Some(nic) = self.active_nic_mut() {
                    nic.dns = value.to_owned();
                }
            }
            FieldId::RemoteIndex => self.remote_index = value.to_owned(),
            FieldId::ErasePhrase => self.erase_phrase = value.to_owned(),
            FieldId::Password | FieldId::PasswordConfirm | FieldId::WifiPassword => {}
        }
    }

    pub fn set_field_any(&mut self, field: FieldId, value: &str) {
        match field {
            FieldId::Password => self.password.set(value),
            FieldId::PasswordConfirm => self.password_confirm.set(value),
            FieldId::WifiPassword => self.wifi_password.set(value),
            _ => self.set_field_plain(field, value),
        }
    }

    pub fn insert_field_char(&mut self, field: FieldId, cursor: usize, ch: char) -> usize {
        if field.is_secret() {
            match field {
                FieldId::Password => self.password.insert_char(cursor, ch),
                FieldId::PasswordConfirm => self.password_confirm.insert_char(cursor, ch),
                FieldId::WifiPassword => self.wifi_password.insert_char(cursor, ch),
                _ => {}
            }
        } else {
            let text = self.field_plain(field);
            let mut chars: Vec<char> = text.chars().collect();
            let at = cursor.min(chars.len());
            chars.insert(at, ch);
            let updated: String = chars.into_iter().collect();
            self.set_field_plain(field, &updated);
        }
        self.revalidate_fields();
        (cursor + 1).min(self.field_char_len(field))
    }

    pub fn backspace_field(&mut self, field: FieldId, cursor: usize) -> usize {
        if cursor == 0 {
            return 0;
        }
        if field.is_secret() {
            match field {
                FieldId::Password => return self.password.backspace(cursor),
                FieldId::PasswordConfirm => return self.password_confirm.backspace(cursor),
                FieldId::WifiPassword => return self.wifi_password.backspace(cursor),
                _ => {}
            }
        }
        let mut chars: Vec<char> = self.field_plain(field).chars().collect();
        let at = cursor.min(chars.len());
        if at > 0 {
            chars.remove(at - 1);
        }
        let updated: String = chars.into_iter().collect();
        self.set_field_plain(field, &updated);
        self.revalidate_fields();
        cursor.saturating_sub(1)
    }

    pub fn delete_field(&mut self, field: FieldId, cursor: usize) -> usize {
        if field.is_secret() {
            match field {
                FieldId::Password => return self.password.delete(cursor),
                FieldId::PasswordConfirm => return self.password_confirm.delete(cursor),
                FieldId::WifiPassword => return self.wifi_password.delete(cursor),
                _ => {}
            }
        }
        let mut chars: Vec<char> = self.field_plain(field).chars().collect();
        let at = cursor.min(chars.len());
        if at < chars.len() {
            chars.remove(at);
        }
        let updated: String = chars.into_iter().collect();
        self.set_field_plain(field, &updated);
        self.revalidate_fields();
        cursor
    }

    pub fn revalidate_fields(&mut self) {
        let mut errors = BTreeMap::new();
        for field in [
            FieldId::Sysname,
            FieldId::Domain,
            FieldId::Endpoint,
            FieldId::BundlePath,
            FieldId::Username,
            FieldId::Uid,
            FieldId::Password,
            FieldId::PasswordConfirm,
            FieldId::WifiSsid,
            FieldId::WifiPassword,
            FieldId::StaticAddress,
            FieldId::StaticGateway,
            FieldId::StaticDns,
            FieldId::RemoteIndex,
            FieldId::ErasePhrase,
        ] {
            if let Some(error) = self.validate_field(field) {
                errors.insert(field, error);
            }
        }
        self.field_errors = errors;
    }

    pub fn field_error(&self, field: FieldId) -> Option<&str> {
        self.field_errors.get(&field).map(String::as_str)
    }

    pub fn validate_field(&self, field: FieldId) -> Option<String> {
        match field {
            FieldId::Sysname => {
                let value = &self.sysname;
                if value.is_empty() {
                    return Some("hostname is required".to_owned());
                }
                if value.len() > 63
                    || value.starts_with('-')
                    || value.ends_with('-')
                    || !value.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
                {
                    return Some(
                        "hostname must be 1-63 lowercase letters, digits or hyphens".to_owned(),
                    );
                }
                None
            }
            FieldId::Domain => {
                if valid_domain(&self.domain) {
                    None
                } else {
                    Some("domain must be dot-separated lowercase DNS labels".to_owned())
                }
            }
            FieldId::Endpoint => {
                if self.topology == TopologyChoice::JoinExistingDomain {
                    let endpoint = self.field_plain(FieldId::Endpoint);
                    if endpoint.trim().is_empty() {
                        Some("authority endpoint is required when joining".to_owned())
                    } else if endpoint.chars().any(char::is_whitespace) {
                        Some("endpoint must not contain whitespace".to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            FieldId::BundlePath => {
                if self.topology == TopologyChoice::JoinExistingDomain
                    && self.join_method == EnrollmentMethod::OfflineBundle
                {
                    let path = self.join_bundle_path.trim();
                    if path.is_empty() {
                        Some("offline enrollment bundle/URI is required".to_owned())
                    } else if !(path.starts_with("r9enroll://")
                        || path.starts_with('/')
                        || path.starts_with("file:"))
                    {
                        Some("enter an r9enroll:// URI or absolute file path".to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            FieldId::Username => {
                let value = &self.username;
                let ok = !value.is_empty()
                    && value.len() <= 32
                    && value.as_bytes()[0].is_ascii_lowercase()
                    && value.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || byte == b'_'
                            || byte == b'-'
                    });
                if ok {
                    None
                } else {
                    Some("username must start with a-z and use a-z0-9_-".to_owned())
                }
            }
            FieldId::Uid => match self.uid.parse::<u32>() {
                Ok(uid) if (1000..=65_535).contains(&uid) => None,
                _ => Some("UID must be an integer in 1000..=65535".to_owned()),
            },
            FieldId::Password => {
                if self.password.is_empty() {
                    Some("password is required".to_owned())
                } else if self.password.char_len() < 8 {
                    Some("password must be at least 8 characters".to_owned())
                } else {
                    None
                }
            }
            FieldId::PasswordConfirm => {
                if self.password_confirm.expose_secret() != self.password.expose_secret() {
                    Some("password confirmation does not match".to_owned())
                } else if self.password_confirm.is_empty() {
                    Some("confirm the password".to_owned())
                } else {
                    None
                }
            }
            FieldId::WifiSsid => {
                let configured = !self.wifi_ssid.is_empty()
                    || self.selected_wifi.is_some()
                    || !self.wifi_password.is_empty();
                if configured {
                    if self.wifi_ssid.trim().is_empty() {
                        Some("SSID is required for Wi-Fi".to_owned())
                    } else if self.wifi_ssid.len() > 32 {
                        Some("SSID must be at most 32 bytes".to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            FieldId::WifiPassword => {
                if self.wifi_security.needs_password()
                    && (!self.wifi_ssid.is_empty() || !self.wifi_password.is_empty())
                {
                    if self.wifi_password.is_empty() {
                        Some("Wi-Fi password is required for secured networks".to_owned())
                    } else if self.wifi_password.char_len() < 8 {
                        Some("Wi-Fi password must be at least 8 characters".to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            FieldId::StaticAddress => {
                let Some(nic) = self.active_nic() else { return None };
                if !nic.static_mode {
                    return None;
                }
                if valid_ipv4_cidr(&nic.address) {
                    None
                } else {
                    Some("static address must be IPv4 with optional /prefix".to_owned())
                }
            }
            FieldId::StaticGateway => {
                let Some(nic) = self.active_nic() else { return None };
                if !nic.static_mode || nic.gateway.trim().is_empty() {
                    return None;
                }
                if valid_ipv4(&nic.gateway) {
                    None
                } else {
                    Some("gateway must be an IPv4 address".to_owned())
                }
            }
            FieldId::StaticDns => {
                let Some(nic) = self.active_nic() else { return None };
                if !nic.static_mode || nic.dns.trim().is_empty() {
                    return None;
                }
                if nic
                    .dns
                    .split(|ch: char| ch == ',' || ch.is_whitespace())
                    .filter(|part| !part.is_empty())
                    .all(valid_ipv4)
                {
                    None
                } else {
                    Some("DNS servers must be comma-separated IPv4 addresses".to_owned())
                }
            }
            FieldId::RemoteIndex => {
                if self.package_source == PackageSource::Remote {
                    let value = self.remote_index.trim();
                    if value.is_empty() {
                        Some("remote package index/source is required".to_owned())
                    } else if value.contains('@') {
                        Some("credentials are not allowed in package source URLs".to_owned())
                    } else if !(value.starts_with("https://")
                        || value.starts_with("venti://")
                        || value.starts_with("http://"))
                    {
                        Some("source must be an https:// or venti:// URL".to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            FieldId::ErasePhrase => {
                if self.reentry && !self.erase_phrase.is_empty() && self.erase_phrase != "ERASE" {
                    Some("type ERASE exactly to confirm destructive reset".to_owned())
                } else {
                    None
                }
            }
        }
    }

    pub fn first_field_error(&self) -> Option<String> {
        self.field_errors.values().next().cloned()
    }

    pub fn validation_errors(&self) -> Vec<String> {
        let mut out: Vec<String> = self.field_errors.values().cloned().collect();
        if let Some(error) = &self.desktop_error {
            out.push(error.clone());
        }
        if let Some(error) = &self.desktop_edit_error {
            out.push(error.clone());
        }
        if let Err(error) = self.selection.validate(&self.catalog) {
            out.push(error);
        }
        if let Err(error) = self.validate_autostart() {
            out.push(error);
        }
        out
    }

    pub fn validate_dependencies(&self) -> Result<(), String> {
        self.selection.validate(&self.catalog)?;
        self.validate_autostart()
    }

    fn validate_autostart(&self) -> Result<(), String> {
        let apps = self.catalog.autostart_apps();
        let effective = self.selection.effective_packages(&self.catalog);
        for id in &self.autostart_selected {
            let Some(app) = apps.iter().find(|app| &app.id == id) else {
                return Err(format!("auto-start app {id} is not in the effective catalog"));
            };
            if !effective.contains(&app.package) {
                return Err(format!(
                    "auto-start app {} requires missing package {}",
                    app.name, app.package
                ));
            }
        }
        validate_startup_windows(&self.startup_windows).map_err(|err| err.to_string())?;
        for window in &self.startup_windows {
            let known = apps.iter().any(|app| {
                self.autostart_selected.contains(&app.id)
                    && (window.command == app.command || window.command == app.id)
            });
            if !known {
                return Err(format!(
                    "startup window command '{}' does not match a selected auto-start app",
                    window.command
                ));
            }
        }
        Ok(())
    }

    pub fn sync_core(&mut self, core: &mut WizardCore) {
        if self.validate_field(FieldId::Sysname).is_none() && !self.sysname.is_empty() {
            core.sysname = self.sysname.clone();
        }
        if self.validate_field(FieldId::Domain).is_none() && !self.domain.is_empty() {
            core.domain = self.domain.clone();
        }
        core.topology = self.topology;
        core.unlock_policy = self.unlock_policy;
        core.root_ca_pub_hex = self.root_ca_pub_hex.clone();
        if !self.join_endpoints.is_empty() || self.topology == TopologyChoice::JoinExistingDomain {
            core.join_endpoints = self.join_endpoints.clone();
        }
        core.join_method = self.join_method.clone();
        core.requested_groups = self.requested_groups.clone();
        core.roles = self.roles();
        core.regenerate_or_patch_nix();
        if core.user_customized_nix {
            return;
        }
        let mut draft = core.build_draft_spec();
        let desktop_enabled = self.selection.is_service_enabled("desktop");
        draft.services.desktop.enable = desktop_enabled;
        draft.services.desktop.vdbar_enable = self.vdbar_enable;
        draft.services.desktop.local_workspaces = self.local_workspaces;
        draft.services.desktop.auto_launch =
            if self.startup_windows.is_empty() { self.auto_launch.clone() } else { Vec::new() };
        draft.services.desktop.bar.enable = self.bar_enable;
        draft.services.desktop.bar.position = self.bar_position.clone();
        draft.services.desktop.settings = self.desktop_settings.clone();
        draft.services.desktop.startup_windows = self.startup_windows.clone();
        draft.services.venti.enable = self.selection.is_service_enabled("venti");
        draft.services.fossil.enable = self.selection.is_service_enabled("fossil");
        draft.services.audio.enable = self.selection.is_service_enabled("audio");
        draft.services.webfs.enable = self.selection.is_service_enabled("webfs");
        draft.services.upas.enable = self.selection.is_service_enabled("upas");
        draft.services.crlsync.enable = self.selection.is_service_enabled("crlsync");
        draft.discover.enable = self.selection.is_service_enabled("discover");
        draft.services.desktop.plumber.enable = self.selection.is_service_enabled("plumber");
        draft.services.desktop.bar.enable = self.bar_enable;
        draft.services.r9sl.enable = self.selection.is_service_enabled("r9sl");
        draft.services.dmz.enroll_enable = self.selection.is_service_enabled("enrollment");
        let effective_packages = self.selection.effective_packages(&self.catalog);
        let effective_sources = self.selection.effective_sources(&self.catalog);
        for name in &effective_packages {
            if allowed_in_layer(name, "system") && !draft.environment.system_packages.contains(name)
            {
                draft.environment.system_packages.push(name.clone());
            }
        }
        for name in &effective_sources {
            if allowed_in_layer(name, "source") && !draft.environment.source_trees.contains(name) {
                draft.environment.source_trees.push(name.clone());
            }
        }
        draft.environment.system_packages.sort();
        draft.environment.system_packages.dedup();
        draft.environment.source_trees.sort();
        draft.environment.source_trees.dedup();
        core.config_nix_buf = emit_configuration_nix(&draft);
        core.revalidate_buffers();
    }

    pub fn restore_desktop_raw(&mut self, raw: RawDesktopSettings) {
        if let Ok(settings) = validate(&raw) {
            self.desktop_raw = raw;
            self.desktop_settings = settings;
            self.desktop_error = None;
        }
        self.desktop_edit = None;
        self.desktop_edit_error = None;
    }

    pub fn reset_desktop(&mut self, core: &mut WizardCore) {
        let raw = RawDesktopSettings::default();
        if validate(&raw).is_ok() {
            self.desktop_raw = raw;
            self.desktop_settings = DesktopSettings::default();
            self.desktop_error = None;
            self.desktop_edit = None;
            self.desktop_edit_error = None;
            self.vdbar_enable = true;
            self.local_workspaces = 4;
            self.bar_enable = false;
            self.bar_position = "br".to_owned();
            self.auto_launch = vec!["acme".to_owned()];
            self.sync_core(core);
        }
    }

    pub fn changed_desktop_leaves(&self) -> Vec<DesktopChange> {
        let defaults = desktop_customization_leaves(&RawDesktopSettings::default());
        let current = desktop_customization_leaves(&self.desktop_raw);
        let mut out = Vec::new();
        for ((path, old), (_, new)) in defaults.iter().zip(current.iter()) {
            if !old.deep_eq(new) {
                out.push(DesktopChange {
                    path: path.clone(),
                    old_value: format_nix_value(old),
                    new_value: format_nix_value(new),
                });
            }
        }
        let default_role = DesktopRole {
            enable: false,
            window_manager: "rio-gpui".to_owned(),
            vdbar_enable: true,
            local_workspaces: 4,
            auto_launch: vec!["acme".to_owned()],
            export_remote_rio: false,
            bar: r9_nixcfg::schema::DesktopBarSpec {
                enable: false,
                position: "br".to_owned(),
                separator: " | ".to_owned(),
                width: 0,
                date_format: "%Y-%m-%d %H:%M".to_owned(),
                show_sysstat: true,
                show_swap: true,
            },
            plumber: r9_nixcfg::schema::DesktopPlumberSpec {
                enable_r9_enroll: true,
                enable: false,
                rules_files: vec!["/sys/lib/plumb/basic".to_owned()],
                extra_rules: Vec::new(),
            },
            fbcons: r9_nixcfg::schema::DesktopFbconsSpec { enable: false, font: None },
            settings: DesktopSettings::default(),
            startup_windows: Vec::new(),
        };
        let mut rio = Vec::new();
        if self.vdbar_enable != default_role.vdbar_enable {
            rio.push(DesktopChange {
                path: "vdbar.enable".to_owned(),
                old_value: default_role.vdbar_enable.to_string(),
                new_value: self.vdbar_enable.to_string(),
            });
        }
        if self.local_workspaces != default_role.local_workspaces {
            rio.push(DesktopChange {
                path: "vdbar.localWorkspaces".to_owned(),
                old_value: default_role.local_workspaces.to_string(),
                new_value: self.local_workspaces.to_string(),
            });
        }
        if self.bar_enable != default_role.bar.enable {
            rio.push(DesktopChange {
                path: "bar.enable".to_owned(),
                old_value: default_role.bar.enable.to_string(),
                new_value: self.bar_enable.to_string(),
            });
        }
        if self.bar_position != default_role.bar.position {
            rio.push(DesktopChange {
                path: "bar.position".to_owned(),
                old_value: default_role.bar.position.clone(),
                new_value: self.bar_position.clone(),
            });
        }
        out.extend(rio);
        out
    }

    pub fn desktop_controls(&self) -> Vec<DesktopControlRow> {
        let defaults = desktop_customization_leaves(&RawDesktopSettings::default());
        let current = desktop_customization_leaves(&self.desktop_raw);
        let mut out = Vec::new();
        for ((path, default_value), (_, value)) in defaults.iter().zip(current.iter()) {
            let kind = desktop_control_kind(path, default_value);
            out.push(DesktopControlRow {
                path: path.clone(),
                label: desktop_control_label(path),
                value: format_nix_value(value),
                kind,
                changed: !default_value.deep_eq(value),
            });
        }
        out
    }

    pub fn rio_controls(&self) -> Vec<RioControlRow> {
        vec![
            RioControlRow {
                id: "vdbar.enable",
                label: "vdbar enabled".to_owned(),
                value: self.vdbar_enable.to_string(),
                changed: !self.vdbar_enable,
            },
            RioControlRow {
                id: "vdbar.localWorkspaces",
                label: "workspace count".to_owned(),
                value: self.local_workspaces.to_string(),
                changed: self.local_workspaces != 4,
            },
            RioControlRow {
                id: "bar.enable",
                label: "desktop bar enabled".to_owned(),
                value: self.bar_enable.to_string(),
                changed: self.bar_enable,
            },
            RioControlRow {
                id: "bar.position",
                label: "bar position (tl/tr/bl/br)".to_owned(),
                value: self.bar_position.clone(),
                changed: self.bar_position != "br",
            },
        ]
    }

    pub fn activate_desktop_control(
        &mut self,
        cursor: usize,
        core: Option<&mut WizardCore>,
    ) -> Result<(), String> {
        let controls = self.desktop_controls();
        let Some(control) = controls.get(cursor) else { return Ok(()) };
        let path = control.path.clone();
        match control.kind {
            DesktopControlKind::Bool => {
                let new_value = if control.value == "true" { "false" } else { "true" };
                self.apply_desktop_edit(&path, new_value)?;
            }
            DesktopControlKind::Enum(values) => {
                let index = values.iter().position(|value| *value == control.value).unwrap_or(0);
                let new_value = values[(index + 1) % values.len()];
                self.apply_desktop_edit(&path, new_value)?;
            }
            DesktopControlKind::Int => {
                if let Ok(value) = control.value.parse::<i64>() {
                    self.apply_desktop_edit(&path, &(value + 1).to_string())?;
                } else {
                    self.begin_desktop_edit(&path);
                }
            }
            DesktopControlKind::Str | DesktopControlKind::List => {
                self.begin_desktop_edit(&path);
            }
        }
        if let Some(core) = core {
            self.sync_core(core);
        }
        Ok(())
    }

    pub fn adjust_desktop_control(
        &mut self,
        cursor: usize,
        delta: i64,
        core: Option<&mut WizardCore>,
    ) -> Result<(), String> {
        let controls = self.desktop_controls();
        let Some(control) = controls.get(cursor) else { return Ok(()) };
        if control.kind == DesktopControlKind::Int {
            let value = control.value.parse::<i64>().unwrap_or(0).saturating_add(delta);
            let path = control.path.clone();
            self.apply_desktop_edit(&path, &value.to_string())?;
            if let Some(core) = core {
                self.sync_core(core);
            }
        }
        Ok(())
    }

    pub fn begin_desktop_edit(&mut self, path: &str) {
        let controls = self.desktop_controls();
        if let Some(control) = controls.into_iter().find(|control| control.path == path) {
            let initial = if control.value == "(unset)" { String::new() } else { control.value };
            self.desktop_edit = Some(DesktopEdit { path: path.to_owned(), text: initial });
            self.desktop_edit_error = None;
        }
    }

    pub fn update_desktop_edit_text(&mut self, text: &str) -> Result<(), String> {
        let Some(edit) = self.desktop_edit.clone() else { return Ok(()) };
        match self.try_apply_desktop_value(&edit.path, text) {
            Ok(()) => {
                self.desktop_edit = Some(DesktopEdit { path: edit.path, text: text.to_owned() });
                self.desktop_edit_error = None;
                Ok(())
            }
            Err(error) => {
                self.desktop_edit = Some(DesktopEdit { path: edit.path, text: text.to_owned() });
                self.desktop_edit_error = Some(error.clone());
                Err(error)
            }
        }
    }

    pub fn commit_desktop_edit(&mut self) -> Result<(), String> {
        let Some(edit) = self.desktop_edit.clone() else { return Ok(()) };
        let result = self.try_apply_desktop_value(&edit.path, &edit.text);
        match result {
            Ok(()) => {
                self.desktop_edit = None;
                self.desktop_edit_error = None;
                Ok(())
            }
            Err(error) => {
                self.desktop_edit_error = Some(error.clone());
                Err(error)
            }
        }
    }

    pub fn cancel_desktop_edit(&mut self) {
        self.desktop_edit = None;
        self.desktop_edit_error = None;
    }

    fn apply_desktop_edit(&mut self, path: &str, value: &str) -> Result<(), String> {
        self.try_apply_desktop_value(path, value)
    }

    fn try_apply_desktop_value(&mut self, path: &str, value: &str) -> Result<(), String> {
        let mut raw = self.desktop_raw.clone();
        apply_desktop_leaf(&mut raw, path, value)?;
        let settings =
            validate(&raw).map_err(|error| format!("services.desktop.{path}: {error}"))?;
        self.desktop_raw = raw;
        self.desktop_settings = settings;
        self.desktop_error = None;
        Ok(())
    }

    pub fn activate_rio_control(
        &mut self,
        cursor: usize,
        core: Option<&mut WizardCore>,
    ) -> Result<(), String> {
        match cursor % 4 {
            0 => self.vdbar_enable = !self.vdbar_enable,
            1 => {
                self.local_workspaces = match self.local_workspaces {
                    4 => 6,
                    6 => 8,
                    8 => 2,
                    _ => 4,
                }
            }
            2 => self.bar_enable = !self.bar_enable,
            _ => {
                self.bar_position = match self.bar_position.as_str() {
                    "br" => "bl",
                    "bl" => "tr",
                    "tr" => "tl",
                    _ => "br",
                }
                .to_owned()
            }
        }
        if let Some(core) = core {
            self.sync_core(core);
        }
        Ok(())
    }

    pub fn toggle_service(&mut self, id: &str) {
        if self.selection.is_service_enabled(id) {
            self.selection.disable_service(id);
            if id == "desktop" {
                self.autostart_selected.clear();
                self.startup_windows.clear();
            }
        } else {
            self.selection.enable_service(id);
        }
        self.sync_autostart_windows();
    }

    pub fn toggle_autostart_app(&mut self, app_id: &str) {
        let apps = self.catalog.autostart_apps();
        let Some(app) = apps.iter().find(|app| app.id == app_id).cloned() else { return };
        if self.autostart_selected.remove(app_id) {
            let command = app.command.clone();
            self.startup_windows
                .retain(|window| window.command != command && window.command != app.id);
        } else {
            self.autostart_selected.insert(app_id.to_owned());
            if !self.selection.effective_packages(&self.catalog).contains(&app.package) {
                let source =
                    self.catalog.package(&app.package).is_some_and(|package| package.source_tree);
                if source {
                    self.selection.explicit_sources.insert(app.package.clone());
                } else {
                    self.selection.explicit_packages.insert(app.package.clone());
                }
            }
        }
        self.sync_autostart_windows();
    }

    pub fn sync_autostart_windows(&mut self) {
        let apps = self.catalog.autostart_apps();
        let selected: Vec<&AutoStartApp> =
            apps.iter().filter(|app| self.autostart_selected.contains(&app.id)).collect();
        // Drop stale windows for apps no longer selected.
        self.startup_windows.retain(|window| {
            selected.iter().any(|app| window.command == app.command || window.command == app.id)
        });
        for (index, app) in selected.iter().enumerate() {
            if self
                .startup_windows
                .iter()
                .any(|window| window.command == app.command || window.command == app.id)
            {
                continue;
            }
            let x = 5 + (index as i64 % 4) * 20;
            let y = 5 + (index as i64 / 4) * 25;
            let window = StartupWindow {
                command: app.command.clone(),
                x: r9_nixcfg::r9_desktop_config::GeometryValue::Text(format!("{x}%")),
                y: r9_nixcfg::r9_desktop_config::GeometryValue::Text(format!("{y}%")),
                width: r9_nixcfg::r9_desktop_config::GeometryValue::Text("40%".to_owned()),
                height: r9_nixcfg::r9_desktop_config::GeometryValue::Text("45%".to_owned()),
                label: Some(app.name.clone()),
                workspace: (index as i64 / 4).min(64),
            };
            self.startup_windows.push(window);
        }
    }

    pub fn save_positions_windows(&mut self, windows: Vec<StartupWindow>) -> Result<(), String> {
        validate_startup_windows(&windows).map_err(|error| error.to_string())?;
        self.startup_windows = windows;
        self.sync_autostart_windows();
        self.validate_autostart()
    }

    pub fn editor_apps(&self) -> Vec<EditorApp> {
        let apps = self.catalog.autostart_apps();
        apps.into_iter()
            .filter(|app| self.autostart_selected.contains(&app.id))
            .map(|app| EditorApp::new(app.id, app.name, app.command, app.package))
            .collect()
    }

    pub fn selected_autostart_apps(&self) -> Vec<AutoStartApp> {
        self.catalog
            .autostart_apps()
            .into_iter()
            .filter(|app| self.autostart_selected.contains(&app.id))
            .collect()
    }

    pub fn request_package_toggle(&mut self, package_id: &str) -> Option<CascadeOutcome> {
        let Some(entry) = self.catalog.package(package_id).cloned() else { return None };
        let effective = if entry.source_tree {
            self.selection.effective_sources(&self.catalog)
        } else {
            self.selection.effective_packages(&self.catalog)
        };
        let explicit_set = if entry.source_tree {
            &self.selection.explicit_sources
        } else {
            &self.selection.explicit_packages
        };
        let is_selected = effective.contains(package_id);
        if !is_selected {
            if entry.source_tree {
                self.selection.explicit_sources.insert(package_id.to_owned());
            } else {
                self.selection.explicit_packages.insert(package_id.to_owned());
            }
            return Some(CascadeOutcome {
                package_id: package_id.to_owned(),
                removed_services: Vec::new(),
                removed_autostart: Vec::new(),
            });
        }
        let service_ids = if entry.source_tree {
            self.selection.required_service_ids_for_source(&self.catalog, package_id)
        } else {
            self.selection.required_service_ids_for_package(&self.catalog, package_id)
        };
        let services: Vec<String> = service_ids
            .iter()
            .map(|id| {
                self.catalog
                    .service(id)
                    .map(|service| service.name.clone())
                    .unwrap_or_else(|| id.clone())
            })
            .collect();
        let autostart: Vec<String> = self
            .catalog
            .autostart_apps()
            .into_iter()
            .filter(|app| self.autostart_selected.contains(&app.id) && app.package == package_id)
            .map(|app| app.name)
            .collect();
        let is_explicit = explicit_set.contains(package_id);
        if services.is_empty() && autostart.is_empty() {
            if entry.source_tree {
                self.selection.explicit_sources.remove(package_id);
            } else {
                self.selection.explicit_packages.remove(package_id);
            }
            return Some(CascadeOutcome {
                package_id: package_id.to_owned(),
                removed_services: Vec::new(),
                removed_autostart: Vec::new(),
            });
        }
        if services.is_empty() && !is_explicit {
            // An inherited selection always has a provider; be defensive.
        }
        let message = dependency_message(package_id, &services, &autostart, entry.source_tree);
        self.dialog = Some(DependencyDialog {
            package_id: package_id.to_owned(),
            source_tree: entry.source_tree,
            affected_services: services,
            affected_service_ids: service_ids,
            affected_autostart: autostart,
            message,
        });
        None
    }

    pub fn confirm_dialog(&mut self, cont: bool) -> Option<CascadeOutcome> {
        let dialog = self.dialog.take()?;
        if !cont {
            return Some(CascadeOutcome {
                package_id: dialog.package_id,
                removed_services: Vec::new(),
                removed_autostart: Vec::new(),
            });
        }
        let package_id = dialog.package_id.clone();
        if dialog.source_tree {
            self.selection.explicit_sources.remove(&package_id);
        } else {
            self.selection.explicit_packages.remove(&package_id);
        }
        let mut removed_services = Vec::new();
        for service in &self.catalog.services {
            if dialog.affected_service_ids.contains(&service.id) {
                let required = if dialog.source_tree {
                    service.required_sources.contains(&package_id)
                } else {
                    service.required_packages.contains(&package_id)
                };
                if required && self.selection.enabled_services.remove(&service.id) {
                    removed_services.push(service.id.clone());
                }
            }
        }
        let affected_apps: Vec<String> = self
            .catalog
            .autostart_apps()
            .into_iter()
            .filter(|app| self.autostart_selected.contains(&app.id) && app.package == package_id)
            .map(|app| app.id)
            .collect();
        for app in &affected_apps {
            self.autostart_selected.remove(app);
        }
        self.startup_windows.retain(|window| {
            !self.catalog.autostart_apps().iter().any(|app| {
                affected_apps.contains(&app.id)
                    && (window.command == app.command || window.command == app.id)
            })
        });
        if removed_services.iter().any(|id| id == "desktop") {
            // Cascading away desktop also drops desktop-only auto-start apps.
            let remaining_apps: Vec<String> = self.autostart_selected.iter().cloned().collect();
            for app in &remaining_apps {
                if let Some(entry) =
                    self.catalog.autostart_apps().into_iter().find(|a| &a.id == app)
                    && self
                        .catalog
                        .services
                        .iter()
                        .find(|service| service.id == "desktop")
                        .is_some_and(|service| {
                            service.required_packages.contains(&entry.package)
                                || service.required_sources.contains(&entry.package)
                        })
                {
                    self.autostart_selected.remove(app);
                }
            }
        }
        self.sync_autostart_windows();
        let mut removed_autostart = dialog.affected_autostart;
        if removed_autostart.is_empty() {
            removed_autostart = affected_apps;
        }
        Some(CascadeOutcome { package_id, removed_services, removed_autostart })
    }

    pub fn can_commit(&self) -> Result<(), String> {
        if !self.confirm_checkbox {
            return Err("check the destructive factory-reset authorization box".to_owned());
        }
        if self.reentry && self.erase_phrase != "ERASE" {
            return Err("type ERASE exactly to confirm destructive reinstall".to_owned());
        }
        if let Some(error) = self.first_field_error() {
            return Err(error);
        }
        if let Some(error) = &self.desktop_error {
            return Err(error.clone());
        }
        self.validate_dependencies()?;
        Ok(())
    }

    pub fn summary_lines(&self, core: &WizardCore) -> Vec<String> {
        let mut out = Vec::new();
        out.push(format!(
            "topology: {}  hostname: {}.{}",
            self.topology.as_str(),
            self.sysname,
            self.domain
        ));
        out.push(format!(
            "first user: {} (UID {}) [secret sealed, not in Nix]",
            self.username, self.uid
        ));
        let nics: Vec<String> = self
            .nics
            .iter()
            .map(|nic| {
                let kind = if nic.wireless { "wireless" } else { "wired" };
                let mode = if nic.static_mode { "static" } else { "dhcpv4" };
                let ipv6 = if nic.ipv6_slaac { "slaac" } else { "no-slaac" };
                format!("{} ({}, {}, {})", nic.name, kind, mode, ipv6_slaac_label(ipv6))
            })
            .collect();
        out.push(format!(
            "network: {}",
            if nics.is_empty() { "none probed".to_owned() } else { nics.join(", ") }
        ));
        if !self.wifi_ssid.is_empty() {
            out.push(format!(
                "wi-fi: SSID {} ({}) [PSK hidden]",
                self.wifi_ssid,
                self.wifi_security.as_str()
            ));
        }
        let services: Vec<String> = self
            .catalog
            .services
            .iter()
            .filter(|service| self.selection.is_service_enabled(&service.id))
            .map(|service| service.id.clone())
            .collect();
        out.push(format!(
            "services: {}",
            if services.is_empty() { "(none)".to_owned() } else { services.join(", ") }
        ));
        out.push(format!(
            "packages: {} effective ({} explicit, {} inherited); sources: {}",
            self.selection.effective_packages(&self.catalog).len(),
            self.selection.explicit_packages.len(),
            self.selection.inherited_packages(&self.catalog).len(),
            self.selection.effective_sources(&self.catalog).len()
        ));
        let apps: Vec<String> =
            self.selected_autostart_apps().into_iter().map(|app| app.name).collect();
        out.push(format!(
            "auto-start: {} ({} startupWindows)",
            if apps.is_empty() { "(none)".to_owned() } else { apps.join(", ") },
            self.startup_windows.len()
        ));
        let changes = self.changed_desktop_leaves();
        if changes.is_empty() {
            out.push("desktop: defaults unchanged".to_owned());
        } else {
            for change in &changes {
                out.push(format!(
                    "desktop: services.desktop.{} = {} (default {})",
                    change.path, change.new_value, change.old_value
                ));
            }
        }
        let disk = core
            .active_disk()
            .map(|disk| {
                format!(
                    "{} ({}, {} GiB)",
                    disk.dev_dir,
                    disk.model,
                    disk.total_bytes / crate::wizard::GIB
                )
            })
            .unwrap_or_else(|| "ram-ephemeral (diskless)".to_owned());
        out.push(format!(
            "storage: {}; {} planned partition(s); gen-0000 installer preserved",
            disk,
            core.planned_partitions().len()
        ));
        out.push("new generation: gen-0001 (boot default after activation)".to_owned());
        for warning in core.role_warnings() {
            out.push(format!("warning: {warning}"));
        }
        out
    }

    pub fn check_connectivity_status_text(&self) -> String {
        let detail = if self.connectivity.detail.is_empty() {
            String::new()
        } else {
            format!(" — {}", self.connectivity.detail)
        };
        format!(
            "address {} | gateway {} | DNS {} | package source {}{}",
            self.connectivity.address.as_str(),
            self.connectivity.gateway.as_str(),
            self.connectivity.dns.as_str(),
            self.connectivity.package_source.as_str(),
            detail
        )
    }
}

fn ipv6_slaac_label(label: &str) -> &str {
    label
}

fn initialize_selection(
    selection: &mut PackageSelection,
    core: &WizardCore,
    draft: &r9_nixcfg::schema::NodeSpec,
    catalog: &FrontendCatalog,
) {
    for service in &catalog.services {
        let enabled = match service.id.as_str() {
            "venti" => draft.services.venti.enable,
            "fossil" => draft.services.fossil.enable,
            "cpusrv" => core.roles.cpu,
            "gpu" => core.roles.gpu,
            "desktop" => core.roles.desktop,
            "audio" => draft.services.audio.enable,
            "r9sl" => core.roles.r9sl,
            "enrollment" => core.roles.dmz_enroll,
            "discover" => draft.discover.enable,
            "crlsync" => draft.services.crlsync.enable,
            "plumber" => draft.services.desktop.plumber.enable,
            "bar" => draft.services.desktop.bar.enable,
            "webfs" => draft.services.webfs.enable,
            "upas" => draft.services.upas.enable,
            "migration" => draft.services.cpu.migration_enable,
            _ => false,
        };
        if enabled {
            selection.enable_service(&service.id);
        }
    }
}

fn valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    })
}

fn valid_ipv4(text: &str) -> bool {
    let parts: Vec<&str> = text.trim().split('.').collect();
    parts.len() == 4
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 3
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u16>().is_ok_and(|value| value <= 255)
        })
}

fn valid_ipv4_cidr(text: &str) -> bool {
    let Some((addr, prefix)) = text.trim().split_once('/') else {
        return valid_ipv4(text);
    };
    valid_ipv4(addr) && prefix.parse::<u8>().is_ok_and(|bits| bits <= 32)
}

fn decode_hex_32(text: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    let digits: Vec<u8> = text
        .bytes()
        .filter_map(|byte| match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        })
        .collect();
    for (index, pair) in digits.chunks(2).take(32).enumerate() {
        if pair.len() == 2 {
            out[index] = (pair[0] << 4) | pair[1];
        }
    }
    out
}

fn format_nix_value(value: &NixValue) -> String {
    match value {
        NixValue::Null => "(unset)".to_owned(),
        NixValue::Bool(value) => value.to_string(),
        NixValue::Int(value) => value.to_string(),
        NixValue::Str(value) => value.clone(),
        NixValue::List(items) => items.iter().map(format_nix_value).collect::<Vec<_>>().join(", "),
        other => format!("{other:?}"),
    }
}

fn desktop_control_label(path: &str) -> String {
    path.replace('.', " ")
        .replace("theme colors ", "palette ")
        .replace("effects ", "")
        .replace("shell ", "")
}

fn desktop_control_kind(path: &str, default: &NixValue) -> DesktopControlKind {
    match path {
        "background.fit" => DesktopControlKind::Enum(&[
            "cover", "fill", "contain", "fit", "stretch", "center", "tile",
        ]),
        "theme.preset" => DesktopControlKind::Enum(&["plan9-classic", "dark", "light"]),
        "shell.font.source" => DesktopControlKind::Enum(&["builtin", "plan9", "ttf"]),
        "shell.font.weight" => DesktopControlKind::Enum(&["normal", "bold"]),
        "input.scroll.linesPerStep" => DesktopControlKind::Enum(&["1", "2", "3", "page"]),
        _ => match default {
            NixValue::Bool(_) => DesktopControlKind::Bool,
            NixValue::Int(_) => DesktopControlKind::Int,
            NixValue::List(_) => DesktopControlKind::List,
            _ => DesktopControlKind::Str,
        },
    }
}

/// Apply one schema leaf value from text input to `raw`.
pub fn apply_desktop_leaf(
    raw: &mut RawDesktopSettings,
    path: &str,
    value: &str,
) -> Result<(), String> {
    let parse_bool = |value: &str| match value {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        _ => Err(format!("{path}: expected true or false")),
    };
    let parse_int =
        |value: &str| value.trim().parse::<i64>().map_err(|_| format!("{path}: expected integer"));
    if let Some(role_key) = path.strip_prefix("theme.colors.") {
        let role = ColorRole::from_key(role_key)
            .ok_or_else(|| format!("{path}: unknown theme color role"))?;
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed == "(unset)" || trimmed == "null" {
            raw.theme_colors.remove(&role);
        } else {
            raw.theme_colors.insert(role, trimmed.to_owned());
        }
        return Ok(());
    }
    match path {
        "background.image" => {
            let trimmed = value.trim();
            raw.background_image = if trimmed.is_empty() || trimmed == "(unset)" {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        "background.fit" => raw.background_fit = value.trim().to_owned(),
        "background.color" => {
            let trimmed = value.trim();
            raw.background_color = if trimmed.is_empty() || trimmed == "(unset)" {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        "theme.preset" => raw.theme_preset = value.trim().to_owned(),
        "theme.borderWidth" => raw.theme_border_width = parse_int(value)?,
        "effects.dropShadow.enable" => raw.shadow_enable = parse_bool(value)?,
        "effects.dropShadow.offsetX" => raw.shadow_offset_x = parse_int(value)?,
        "effects.dropShadow.offsetY" => raw.shadow_offset_y = parse_int(value)?,
        "effects.dropShadow.radius" => raw.shadow_radius = parse_int(value)?,
        "effects.dropShadow.spread" => raw.shadow_spread = parse_int(value)?,
        "effects.dropShadow.color" => raw.shadow_color = value.trim().to_owned(),
        "effects.dropShadow.opacity" => raw.shadow_opacity = parse_int(value)?,
        "effects.windowOpacity.focused" => raw.opacity_focused = parse_int(value)?,
        "effects.windowOpacity.unfocused" => raw.opacity_unfocused = parse_int(value)?,
        "shell.font.source" => raw.font_source = value.trim().to_owned(),
        "shell.font.family" => raw.font_family = value.trim().to_owned(),
        "shell.font.path" => {
            let trimmed = value.trim();
            raw.font_path = if trimmed.is_empty() || trimmed == "(unset)" {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        "shell.font.fallbackPaths" => {
            raw.font_fallback_paths = split_list(value);
        }
        "shell.font.scale" => raw.font_scale = parse_int(value)?,
        "shell.font.size" => raw.font_size = parse_int(value)?,
        "shell.font.lineSpacing" => raw.font_line_spacing = parse_int(value)?,
        "shell.font.padding" => raw.font_padding = parse_int(value)?,
        "shell.font.weight" => raw.font_weight = value.trim().to_owned(),
        "shell.font.antialias" => raw.font_antialias = parse_bool(value)?,
        "shell.trueColor" => raw.true_color = parse_bool(value)?,
        "input.mouse.bindings" => raw.mouse_bindings = split_list(value),
        "input.mouse.chordWindowMs" => raw.chord_window_ms = parse_int(value)?,
        "input.mouse.chordSlopPx" => raw.chord_slop_px = parse_int(value)?,
        "input.scroll.linesPerStep" => {
            let trimmed = value.trim();
            raw.scroll_lines_per_step = if trimmed == "page" {
                RawScrollStep::Str("page".to_owned())
            } else {
                RawScrollStep::Int(parse_int(trimmed)?)
            };
        }
        "input.scroll.invert" => raw.scroll_invert = parse_bool(value)?,
        "input.scroll.followsPointer" => raw.scroll_follows_pointer = parse_bool(value)?,
        "input.scroll.wheel.enable" => raw.scroll_wheel_enable = parse_bool(value)?,
        _ => return Err(format!("unknown services.desktop leaf {path}")),
    }
    Ok(())
}

fn split_list(value: &str) -> Vec<String> {
    value.split(',').map(str::trim).filter(|item| !item.is_empty()).map(str::to_owned).collect()
}

/// Build the paragraph text for a page without touching any state.
pub fn welcome_lines(reentry: bool) -> Vec<String> {
    let mut lines = vec![
        "This first-boot wizard configures a complete Plan r9 node: identity, first user, networking, desktop, services, packages and auto-start.".to_owned(),
        "No mutation happens on this page.".to_owned(),
        "Nothing is changed while you browse or edit. Applying at step 9 validates and stages the new generation before any destructive work begins.".to_owned(),
        "The installer never adopts an authenticated node: credentials, configuration and user data are not reused from a previous installation.".to_owned(),
    ];
    if reentry {
        lines.push("RE-ENTRY WARNING: applying will erase all prior users, credentials, configurations, and data on this node.".to_owned());
        lines.push("You will be asked to type ERASE at the final confirmation step.".to_owned());
    }
    lines
}

pub fn summary_paragraph_for_page(page: Page) -> &'static str {
    match page {
        Page::Welcome => "",
        Page::Identity => {
            "Windows and identity are generated fresh for this node; join imports an authority-issued bundle/URI instead of creating a CA."
        }
        Page::UserNetwork => {
            "Passwords and Wi-Fi PSKs stay in protected memory and are never placed in Nix, previews, logs or URLs."
        }
        Page::Desktop => {
            "Controls are generated from the services.desktop schema; review lists every value changed from defaults."
        }
        Page::Services => "Selecting a service inherits its required packages and source trees.",
        Page::Packages => {
            "Deselecting a required program warns naming every affected service and cascades service deselection on Continue."
        }
        Page::AutoStart => {
            "Selected auto-start apps are represented in startupWindows; Positions opens the mock-rio layout editor."
        }
        Page::Review => {
            "Exact generated hardware.nix and configuration.nix with no secrets; storage layout and changed desktop values."
        }
        Page::Commit => {
            "Explicit factory-reset authorization is required; validation and staging failures are shown before any erase."
        }
    }
}

pub fn preview_lines(text: &str, max: usize) -> Vec<String> {
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines.into_iter().take(max).collect()
}

pub fn ascii_wrap(text: &str, max_chars: usize) -> Vec<String> {
    super::text::wrap_text(text, max_chars)
}
