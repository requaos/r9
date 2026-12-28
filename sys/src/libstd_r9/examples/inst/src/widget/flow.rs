#![forbid(unsafe_code)]

//! Thin frontend view/snapshot over Agent B's authoritative `WizardCore`.
//!
//! `FlowState` owns only transient UI edit buffers (uncommitted password
//! confirmation text, a desktop scalar edit, selected list cursor, apply
//! status).  Every committed wizard value lives in `WizardCore`: all edits
//! call core methods (or update core fields where a method accepts partial
//! input) and regenerate Nix through the core emitter, then refresh this
//! projection.  The service/package/auto-start catalog is built from the
//! shared `inst::catalog` / `r9_nixcfg::pkgs` records only.

use std::collections::{BTreeMap, BTreeSet};

use r9_nixcfg::NixValue;
use r9_nixcfg::pkgs::{self, CATALOG, PackageRecord};
use r9_nixcfg::r9_desktop_config::{
    ColorRole, DesktopSettings, RawDesktopSettings, RawScrollStep, StartupWindow, validate,
};
use r9_nixcfg::schema::{
    DesktopBarSpec, EnrollmentMethod, UnlockPolicy, desktop_customization_leaves,
};

use crate::catalog::{
    self, ContributorKind, ContributorRecord, DependencyWarning, DeselectionOutcome,
};
pub use crate::model::{ConnectivityStatus, PackageSource, WifiScanEntry, WifiSecurity};
use crate::model::{
    Ipv4Mode, LinkKind, NetworkIntegration, NetworkState, PlacementGeometry, StartupPlacement,
};
use crate::network::{RoutePrecedence, WifiSecurity as GWifiSecurity, WifiSettings};
use crate::secret::SecretString;
use crate::wizard::{
    SasFingerprint, TopologyChoice, WizardCore, WizardStep as CoreStep,
    compute_sas_fingerprint, RESET_CONFIRM_PHRASE,
};

use super::editor::EditorApp;
use super::text::SecretUiExt;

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

/// Display adapter for one authoritative `ContributorRecord`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceEntry {
    pub id: String,
    pub option_path: String,
    pub name: String,
    pub description: String,
    pub arches: Vec<String>,
    pub hardware: Vec<String>,
    pub required_packages: Vec<String>,
    pub required_sources: Vec<String>,
    pub conditional_sources: Vec<(String, String)>,
    pub launch_assets: Vec<String>,
    pub initrd_packages: Vec<String>,
    pub unit_binaries: Vec<String>,
    pub kind: ContributorKind,
    pub selectable: bool,
}

impl ServiceEntry {
    pub fn from_contributor(record: &ContributorRecord) -> Self {
        Self {
            id: record.id.to_owned(),
            option_path: record.nix_option.to_owned(),
            name: record.display_name.to_owned(),
            description: record.description.to_owned(),
            arches: record.arches.iter().map(|value| (*value).to_owned()).collect(),
            hardware: record.hardware.iter().map(|value| (*value).to_owned()).collect(),
            required_packages: record
                .required_packages
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
            required_sources: record
                .required_source_trees
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
            conditional_sources: record
                .conditional_source_trees
                .iter()
                .map(|cond| (cond.tree.to_owned(), cond.requires.to_owned()))
                .collect(),
            launch_assets: record.launch_assets.iter().map(|value| (*value).to_owned()).collect(),
            initrd_packages: record
                .initrd_packages
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
            unit_binaries: record.unit_binaries.iter().map(|value| (*value).to_owned()).collect(),
            kind: record.kind,
            selectable: record.selectable,
        }
    }

    pub fn supports_arch(&self, arch: &str) -> bool {
        self.arches.iter().any(|candidate| candidate == arch || candidate == "any")
    }
}

/// Display adapter for one authoritative `PackageRecord`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageEntry {
    pub id: String,
    pub description: String,
    pub source_tree: bool,
    pub layer: String,
    pub arches: Vec<String>,
    pub bins: Vec<String>,
    pub binary_crate: Option<String>,
}

impl PackageEntry {
    pub fn from_record(record: &PackageRecord, arch: &str) -> Self {
        let source_tree = record.allowed_layers.contains(&"source");
        let layer = if source_tree {
            "source"
        } else if record.allowed_layers.contains(&"system") {
            "system"
        } else if record.allowed_layers.contains(&"initrd") {
            "initrd"
        } else {
            "other"
        };
        let bins: Vec<String> = record.bins.iter().map(|bin| (*bin).to_owned()).collect();
        let description = if source_tree {
            format!("source tree ({})", record.allowed_layers.join("/"))
        } else if let Some(crate_name) = record.binary_crate {
            match bins.first() {
                Some(first) => format!("{crate_name} — {first}"),
                None => format!("{crate_name} package"),
            }
        } else {
            format!("{} package", layer)
        };
        Self {
            id: record.name.to_owned(),
            description,
            source_tree,
            layer: layer.to_owned(),
            arches: if arch == "x86_64" || arch == "aarch64" || arch == "riscv64" {
                vec![arch.to_owned()]
            } else {
                vec![
                    "x86_64".to_owned(),
                    "aarch64".to_owned(),
                    "riscv64".to_owned(),
                ]
            },
            bins,
            binary_crate: record.binary_crate.map(str::to_owned),
        }
    }
}

/// Shared-catalog presentation view.  Nothing here is hand-maintained:
/// contributors, auto-start apps and packages come from the authoritative
/// `r9_nixcfg::pkgs` / `inst::catalog` records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontendCatalog {
    pub services: Vec<ServiceEntry>,
    pub packages: Vec<PackageEntry>,
    pub arch: String,
}

impl FrontendCatalog {
    pub fn shared(arch: &str) -> Self {
        let services =
            catalog::contributors().iter().map(ServiceEntry::from_contributor).collect();
        let packages = CATALOG
            .iter()
            .map(|record| PackageEntry::from_record(record, arch))
            .collect();
        Self { services, packages, arch: arch.to_owned() }
    }

    /// Compatibility name: builtins always come from the shared catalog.
    pub fn builtin() -> Self {
        Self::shared("x86_64")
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
        catalog::auto_start_apps()
            .iter()
            .map(|app| AutoStartApp {
                id: app.id.to_owned(),
                name: app.display_name.to_owned(),
                command: app.command.to_owned(),
                package: app.package.to_owned(),
                description: app.description.to_owned(),
            })
            .collect()
    }

    pub fn contributors_requiring_package(
        &self,
        package: &str,
    ) -> Vec<&'static ContributorRecord> {
        catalog::contributors_requiring_package(package)
    }

    pub fn contributors_requiring_source_tree(
        &self,
        tree: &str,
    ) -> Vec<&'static ContributorRecord> {
        catalog::contributors_requiring_source_tree(tree)
    }

    pub fn contributors_requiring_binary(&self, bin: &str) -> Vec<&'static ContributorRecord> {
        catalog::contributors_requiring_binary(bin)
    }

    pub fn package_for_bin(&self, bin: &str) -> Option<&'static PackageRecord> {
        catalog::package_for_bin(bin)
    }

    pub fn closure_for_services(&self, enabled: &[&str]) -> catalog::ContributorClosure {
        catalog::contributor_closure(enabled)
    }

    pub fn selected_auto_start(
        &self,
        enabled: &[&str],
    ) -> Vec<&'static pkgs::AutoStartAppRecord> {
        catalog::selected_auto_start_contributors(enabled)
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
    pub layer: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRow {
    pub id: String,
    pub name: String,
    pub selected: bool,
    pub supported: bool,
    pub description: String,
    pub arches: String,
    pub hardware: String,
    pub option_path: String,
    pub required_summary: String,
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
pub struct CascadeOutcome {
    pub package_id: String,
    pub removed_services: Vec<String>,
    pub removed_autostart: Vec<String>,
}

impl From<DeselectionOutcome> for CascadeOutcome {
    fn from(outcome: DeselectionOutcome) -> Self {
        Self {
            package_id: outcome.package,
            removed_services: outcome.deselected_services,
            removed_autostart: outcome.removed_auto_start,
        }
    }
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ApplyPhase {
    #[default]
    Idle,
    Validating,
    Staging,
    Applying,
    Ready,
    Failed(String),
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
    RemoteIndexPath,
    RemotePubkey,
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
            Self::RemoteIndex => "remote source endpoint",
            Self::RemoteIndexPath => "remote index path (pkgIndex)",
            Self::RemotePubkey => "index pubkey (64 hex)",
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

/// Projection of `model::NicConfig` for rendering and editing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NicConfig {
    pub name: String,
    pub mac: String,
    pub link_up: bool,
    pub wireless: bool,
    pub dhcp_v4: bool,
    pub ipv6_slaac: bool,
    pub ipv6_ra: bool,
    pub static_mode: bool,
    pub address: String,
    pub gateway: String,
    pub dns: String,
    pub wifi_ssid: String,
    pub wifi_security: WifiSecurity,
    pub wifi_password_set: bool,
    pub addresses: Vec<String>,
}

impl NicConfig {
    fn from_model(nic: &crate::model::NicConfig) -> Self {
        let (static_mode, address, gateway, dns, dhcp_v4) = match &nic.ipv4 {
            Ipv4Mode::Dhcp => (false, String::new(), String::new(), String::new(), true),
            Ipv4Mode::Static { address, gateway, dns } => (
                true,
                address.clone(),
                gateway.clone().unwrap_or_default(),
                dns.join(", "),
                false,
            ),
        };
        let (wifi_ssid, wifi_security, wifi_password_set) = match &nic.wifi {
            Some(wifi) => (
                wifi.ssid.clone(),
                wifi.security,
                wifi.password.as_ref().is_some_and(|secret| !secret.is_empty()),
            ),
            None => (String::new(), WifiSecurity::Wpa2Psk, false),
        };
        Self {
            name: nic.name.clone(),
            mac: nic.mac.clone(),
            link_up: nic.link_up,
            wireless: nic.kind == LinkKind::Wireless,
            dhcp_v4,
            ipv6_slaac: nic.ipv6_slaac,
            ipv6_ra: nic.ipv6_ra,
            static_mode,
            address,
            gateway,
            dns,
            wifi_ssid,
            wifi_security,
            wifi_password_set,
            addresses: nic.addresses.clone(),
        }
    }
}

/// Default in-process network integration seam used by host tests and when
/// no live Agent G backend is injected.
#[derive(Default)]
pub struct StubNetworkIntegration {
    pub wifi: BTreeMap<String, Vec<WifiScanEntry>>,
    pub connectivity: Option<ConnectivityStatus>,
    pub apply_error: Option<String>,
    pub applied: bool,
}

impl NetworkIntegration for StubNetworkIntegration {
    fn scan_wifi(&mut self, interface: &str) -> Result<Vec<WifiScanEntry>, String> {
        Ok(self.wifi.get(interface).cloned().unwrap_or_default())
    }

    fn check_connectivity(&mut self, _state: &NetworkState) -> Result<ConnectivityStatus, String> {
        Ok(self.connectivity.unwrap_or_default())
    }

    fn apply(&mut self, _state: &NetworkState) -> Result<(), String> {
        if let Some(error) = &self.apply_error {
            return Err(error.clone());
        }
        self.applied = true;
        Ok(())
    }
}

/// Thin view/snapshot over `WizardCore`.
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
    pub join_sas: Option<SasFingerprint>,
    pub join_sas_verified: bool,

    pub username: String,
    pub uid: String,
    pub password: SecretString,
    pub password_confirm: SecretString,
    pub password_set: bool,

    pub nics: Vec<NicConfig>,
    pub selected_nic: usize,
    pub route_precedence: Vec<String>,
    pub nameservers: Vec<String>,
    pub wifi_networks: Vec<WifiScanEntry>,
    pub selected_wifi: Option<usize>,
    pub wifi_ssid: String,
    pub wifi_security: WifiSecurity,
    pub wifi_password: SecretString,
    pub wifi_scan_status: String,
    pub connectivity: ConnectivityStatus,

    pub package_source: PackageSource,
    pub remote_index: String,
    pub remote_index_path: String,
    pub remote_pubkey: String,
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
    desktop_changes: Vec<DesktopChange>,

    pub catalog: FrontendCatalog,
    service_rows_cache: Vec<ServiceRow>,
    package_rows_cache: Vec<PackageRow>,
    enabled_contributors: BTreeSet<String>,
    explicit_packages: BTreeSet<String>,
    inherited_packages: BTreeSet<String>,
    explicit_sources: BTreeSet<String>,
    inherited_sources: BTreeSet<String>,

    pub autostart_selected: BTreeSet<String>,
    pub startup_windows: Vec<StartupWindow>,
    pub placements: Vec<StartupPlacement>,

    pub reentry: bool,
    pub confirm_checkbox: bool,
    pub erase_phrase: String,
    pub reset_authorized: bool,
    pub dialog: Option<DependencyWarning>,
    pub field_errors: BTreeMap<FieldId, String>,
    pub apply_notice: Option<String>,
}

impl FlowState {
    pub fn new(core: &WizardCore) -> Self {
        let catalog = FrontendCatalog::shared(&core.hw.arch);
        let mut state = Self {
            sysname: String::new(),
            domain: String::new(),
            topology: TopologyChoice::StandaloneFullNode,
            unlock_policy: UnlockPolicy::Passphrase,
            join_endpoints: Vec::new(),
            join_bundle_path: String::new(),
            join_method: EnrollmentMethod::InteractiveSas,
            root_ca_pub_hex: None,
            requested_groups: Vec::new(),
            join_sas: None,
            join_sas_verified: false,
            username: String::new(),
            uid: String::new(),
            password: SecretString::default(),
            password_confirm: SecretString::default(),
            password_set: false,
            nics: Vec::new(),
            selected_nic: 0,
            route_precedence: Vec::new(),
            nameservers: Vec::new(),
            wifi_networks: Vec::new(),
            selected_wifi: None,
            wifi_ssid: String::new(),
            wifi_security: WifiSecurity::Wpa2Psk,
            wifi_password: SecretString::default(),
            wifi_scan_status: "not scanned".to_owned(),
            connectivity: ConnectivityStatus::default(),
            package_source: PackageSource::LocalCatalog,
            remote_index: String::new(),
            remote_index_path: String::new(),
            remote_pubkey: String::new(),
            package_fetch_status: "local catalog ready".to_owned(),
            desktop_raw: RawDesktopSettings::default(),
            desktop_settings: DesktopSettings::default(),
            desktop_error: None,
            desktop_edit: None,
            desktop_edit_error: None,
            vdbar_enable: true,
            local_workspaces: 4,
            bar_enable: false,
            bar_position: "br".to_owned(),
            auto_launch: Vec::new(),
            desktop_changes: Vec::new(),
            catalog,
            service_rows_cache: Vec::new(),
            package_rows_cache: Vec::new(),
            enabled_contributors: BTreeSet::new(),
            explicit_packages: BTreeSet::new(),
            inherited_packages: BTreeSet::new(),
            explicit_sources: BTreeSet::new(),
            inherited_sources: BTreeSet::new(),
            autostart_selected: BTreeSet::new(),
            startup_windows: Vec::new(),
            placements: Vec::new(),
            reentry: false,
            confirm_checkbox: false,
            erase_phrase: String::new(),
            reset_authorized: false,
            dialog: None,
            field_errors: BTreeMap::new(),
            apply_notice: None,
        };
        state.refresh_from_core(core);
        state
    }

    /// Rebuild the projection from `core`.  Transient edit buffers and
    /// apply status stay local UI state; no wizard value is authoritative here.
    pub fn refresh_from_core(&mut self, core: &WizardCore) {
        self.sysname = core.sysname.clone();
        self.domain = core.domain.clone();
        self.topology = core.topology;
        self.unlock_policy = core.unlock_policy;
        self.join_endpoints = core.join_endpoints.clone();
        self.join_bundle_path = core.join_bundle_path.clone().unwrap_or_default();
        self.join_method = core.join_method;
        self.root_ca_pub_hex = core.root_ca_pub_hex.clone();
        self.requested_groups = core.requested_groups.clone();
        self.join_sas = core.join_sas.clone();
        self.join_sas_verified = core.join_sas_verified;

        self.username = core.first_user.username.clone();
        self.uid = core.first_user.uid.clone();
        self.password_set = core.user_password_set();

        self.nics = core.network.nics.iter().map(NicConfig::from_model).collect();
        if !self.nics.is_empty() {
            self.selected_nic = self.selected_nic.min(self.nics.len() - 1);
        } else {
            self.selected_nic = 0;
        }
        self.route_precedence = core.network.route_precedence.clone();
        self.nameservers = core.network.nameservers.clone();
        self.connectivity = core.network.connectivity;
        let wireless = core
            .network
            .nics
            .iter()
            .find(|nic| nic.kind == LinkKind::Wireless);
        if let Some(nic) = wireless {
            self.wifi_networks =
                nic.wifi.as_ref().map(|wifi| wifi.scan_results.clone()).unwrap_or_default();
            self.wifi_ssid = nic.wifi.as_ref().map(|wifi| wifi.ssid.clone()).unwrap_or_default();
            self.wifi_security =
                nic.wifi.as_ref().map(|wifi| wifi.security).unwrap_or(WifiSecurity::Wpa2Psk);
            self.wifi_password = nic
                .wifi
                .as_ref()
                .and_then(|wifi| wifi.password.clone())
                .unwrap_or_default();
            self.selected_wifi = self
                .wifi_networks
                .iter()
                .position(|entry| entry.ssid == self.wifi_ssid);
        } else {
            self.wifi_networks.clear();
            self.selected_wifi = None;
            self.wifi_ssid.clear();
            self.wifi_security = WifiSecurity::Wpa2Psk;
            self.wifi_password = SecretString::default();
        }

        self.package_source = core.package_source.source.clone();
        self.remote_index = match &core.package_source.source {
            PackageSource::LocalCatalog => String::new(),
            PackageSource::RemoteSignedIndex { endpoint } => endpoint.clone(),
        };
        self.remote_index_path = core.package_source.index_path.clone().unwrap_or_default();
        self.remote_pubkey = core.package_source.pubkey_hex.clone().unwrap_or_default();
        self.package_fetch_status = match &core.package_source.source {
            PackageSource::LocalCatalog => "local catalog ready".to_owned(),
            PackageSource::RemoteSignedIndex { .. } if core.package_source.verified => {
                "remote signed index verified".to_owned()
            }
            PackageSource::RemoteSignedIndex { .. } => {
                "remote signed index configured; signature/hash verification runs before erase"
                    .to_owned()
            }
        };

        self.desktop_raw = core.desktop.settings.to_raw();
        self.desktop_settings = core.desktop.settings.clone();
        self.desktop_error = core.validate_desktop_settings().err();
        self.vdbar_enable = core.desktop.vdbar_enable;
        self.local_workspaces = core.desktop.local_workspaces;
        self.bar_enable = core.contributor_enabled("desktop-bar");
        self.bar_position = core.desktop.bar.position.clone();
        self.auto_launch = core.desktop.auto_launch.clone();
        self.desktop_changes = core
            .desktop_changes()
            .into_iter()
            .map(|change| DesktopChange {
                path: change
                    .option_path
                    .strip_prefix("services.desktop.")
                    .unwrap_or(&change.option_path)
                    .to_owned(),
                old_value: change.default_value,
                new_value: change.value,
            })
            .collect();

        self.service_rows_cache = core
            .contributor_rows()
            .into_iter()
            .map(|row| ServiceRow {
                id: row.id,
                name: row.display_name,
                selected: row.enabled,
                supported: row.supported,
                description: row.description,
                arches: row.arches.join("/"),
                hardware: row.hardware.join("/"),
                option_path: row.nix_option,
                required_summary: {
                    let mut parts = row.required_packages;
                    parts.extend(row.required_source_trees);
                    parts.join(", ")
                },
            })
            .collect();
        self.enabled_contributors = core.enabled_contributor_ids().into_iter().collect();
        self.explicit_packages = core.explicit_system_packages.clone();
        self.inherited_packages = core.inherited_packages();
        self.explicit_sources = core.explicit_source_trees.clone();
        self.inherited_sources = core.inherited_source_trees();

        let mut package_rows: Vec<PackageRow> = core
            .package_rows()
            .into_iter()
            .map(|row| {
                let provenance = match (row.explicit, row.inherited) {
                    (true, true) => Some(PackageProvenance::ExplicitAndInherited),
                    (true, false) => Some(PackageProvenance::Explicit),
                    (false, true) => Some(PackageProvenance::Inherited),
                    (false, false) => None,
                };
                let description = self
                    .catalog
                    .package(&row.name)
                    .map(|package| package.description.clone())
                    .unwrap_or_else(|| format!("{} package", row.layer));
                PackageRow {
                    id: row.name,
                    selected: row.selected,
                    provenance,
                    required_by: row.required_by,
                    source_tree: false,
                    description,
                    layer: row.layer.to_owned(),
                }
            })
            .collect();
        for row in core.source_rows() {
            let provenance = match (row.explicit, row.inherited) {
                (true, true) => Some(PackageProvenance::ExplicitAndInherited),
                (true, false) => Some(PackageProvenance::Explicit),
                (false, true) => Some(PackageProvenance::Inherited),
                (false, false) => None,
            };
            package_rows.push(PackageRow {
                id: row.name.clone(),
                selected: row.selected,
                provenance,
                required_by: row.required_by,
                source_tree: true,
                description: self
                    .catalog
                    .package(&row.name)
                    .map(|package| package.description.clone())
                    .unwrap_or_else(|| "source tree".to_owned()),
                layer: "source".to_owned(),
            });
        }
        self.package_rows_cache = package_rows;

        self.autostart_selected =
            core.auto_start_apps_selected().iter().map(|app| app.id.to_owned()).collect();
        self.placements = core.placements();
        self.startup_windows = core.startup_windows();

        self.reentry = core.is_reentry();
        self.confirm_checkbox = core.reset_ack_checkbox;
        self.erase_phrase = core.reset_confirm_phrase.clone();
        self.reset_authorized = core.factory_reset_authorized();
        self.dialog = core.last_dependency_warning.clone();
        self.revalidate_fields(core);
    }

    // ---- read-only snapshot accessors ----

    pub fn service_rows(&self) -> &[ServiceRow] {
        &self.service_rows_cache
    }

    pub fn package_rows(&self) -> &[PackageRow] {
        &self.package_rows_cache
    }

    pub fn service_enabled(&self, id: &str) -> bool {
        self.enabled_contributors.contains(id)
    }

    pub fn effective_packages(&self) -> BTreeSet<String> {
        let mut set = self.explicit_packages.clone();
        set.extend(self.inherited_packages.iter().cloned());
        set
    }

    pub fn effective_sources(&self) -> BTreeSet<String> {
        let mut set = self.explicit_sources.clone();
        set.extend(self.inherited_sources.iter().cloned());
        set
    }

    pub fn autostart_enabled(&self, app_id: &str) -> bool {
        self.autostart_selected.contains(app_id)
    }

    pub fn changed_desktop_leaves(&self) -> Vec<DesktopChange> {
        self.desktop_changes.clone()
    }

    pub fn package_source_label(&self) -> &'static str {
        match self.package_source {
            PackageSource::LocalCatalog => "local catalog/cache",
            PackageSource::RemoteSignedIndex { .. } => "remote signed index",
        }
    }

    pub fn package_source_is_remote(&self) -> bool {
        matches!(self.package_source, PackageSource::RemoteSignedIndex { .. })
    }

    pub fn active_nic(&self) -> Option<&NicConfig> {
        if self.nics.is_empty() {
            None
        } else {
            self.nics.get(self.selected_nic.min(self.nics.len() - 1))
        }
    }

    pub fn wireless_nic_name(&self) -> Option<String> {
        self.nics.iter().find(|nic| nic.wireless).map(|nic| nic.name.clone())
    }

    pub fn route_precedence_label(&self) -> String {
        let wired: Vec<&str> =
            self.nics.iter().filter(|nic| !nic.wireless).map(|nic| nic.name.as_str()).collect();
        let wireless: Vec<&str> =
            self.nics.iter().filter(|nic| nic.wireless).map(|nic| nic.name.as_str()).collect();
        let order: Vec<&str> = self.route_precedence.iter().map(String::as_str).collect();
        let wired_first: Vec<&str> = wired.iter().chain(wireless.iter()).copied().collect();
        let wireless_first: Vec<&str> = wireless.iter().chain(wired.iter()).copied().collect();
        let precedence = if order == wired_first {
            RoutePrecedence::WiredFirst
        } else if order == wireless_first && !wireless.is_empty() {
            RoutePrecedence::WirelessFirst
        } else {
            RoutePrecedence::Explicit(self.route_precedence.clone())
        };
        match precedence {
            RoutePrecedence::WiredFirst => "wired-first".to_owned(),
            RoutePrecedence::WirelessFirst => "wireless-first".to_owned(),
            RoutePrecedence::Explicit(names) if !names.is_empty() => {
                format!("explicit({})", names.join(","))
            }
            RoutePrecedence::Explicit(_) => "auto".to_owned(),
        }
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

    pub fn join_method_options() -> [EnrollmentMethod; 3] {
        [
            EnrollmentMethod::InteractiveSas,
            EnrollmentMethod::OfflineBundle,
            EnrollmentMethod::TokenFile,
        ]
    }

    pub fn sas(&self, core: &WizardCore) -> SasFingerprint {
        if let Some(sas) = &core.join_sas {
            return sas.clone();
        }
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

    // ---- identity / topology edits ----

    pub fn apply_topology(&mut self, core: &mut WizardCore, choice: TopologyChoice) {
        core.apply_topology_preset(choice);
        self.refresh_from_core(core);
    }

    pub fn cycle_topology(&mut self, core: &mut WizardCore) {
        let choices = Self::topology_choices();
        let index = choices.iter().position(|choice| *choice == core.topology).unwrap_or(0);
        let next = choices[(index + 1) % choices.len()];
        self.apply_topology(core, next);
    }

    pub fn cycle_join_method(&mut self, core: &mut WizardCore) {
        let options = Self::join_method_options();
        let index = options.iter().position(|method| *method == core.join_method).unwrap_or(0);
        let next = options[(index + 1) % options.len()];
        core.set_join_method(next);
        core.regenerate_or_patch_nix();
        self.refresh_from_core(core);
    }

    pub fn cycle_unlock_policy(&mut self, core: &mut WizardCore) {
        let next = match core.unlock_policy {
            UnlockPolicy::Passphrase => UnlockPolicy::PlatformSeed,
            UnlockPolicy::PlatformSeed => UnlockPolicy::Ephemeral,
            UnlockPolicy::Ephemeral => UnlockPolicy::DualOperator,
            UnlockPolicy::DualOperator => UnlockPolicy::Passphrase,
        };
        core.unlock_policy = next;
        core.user_customized_nix = false;
        core.regenerate_or_patch_nix();
        self.refresh_from_core(core);
    }

    // ---- field projection/editing ----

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
            FieldId::RemoteIndexPath => self.remote_index_path.clone(),
            FieldId::RemotePubkey => self.remote_pubkey.clone(),
            FieldId::ErasePhrase => self.erase_phrase.clone(),
            FieldId::Password | FieldId::PasswordConfirm | FieldId::WifiPassword => String::new(),
        }
    }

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

    pub fn field_value_for_backup(&self, field: FieldId) -> FieldBackup {
        match field {
            FieldId::Password => FieldBackup::Secret(self.password.clone()),
            FieldId::PasswordConfirm => FieldBackup::Secret(self.password_confirm.clone()),
            FieldId::WifiPassword => FieldBackup::Secret(self.wifi_password.clone()),
            _ => FieldBackup::Plain(self.field_plain(field)),
        }
    }

    pub fn restore_field(&mut self, core: &mut WizardCore, field: FieldId, backup: FieldBackup) {
        match (field, backup) {
            (FieldId::Password, FieldBackup::Secret(value)) => {
                self.password = value;
                self.apply_password_buffers(core);
            }
            (FieldId::PasswordConfirm, FieldBackup::Secret(value)) => {
                self.password_confirm = value;
                self.apply_password_buffers(core);
            }
            (FieldId::WifiPassword, FieldBackup::Secret(value)) => {
                self.wifi_password = value;
                self.apply_wifi_to_core(core);
            }
            (_, FieldBackup::Plain(value)) => self.set_field_any(core, field, &value),
            _ => {}
        }
        self.refresh_from_core(core);
    }

    pub fn set_field_any(&mut self, core: &mut WizardCore, field: FieldId, value: &str) {
        match field {
            FieldId::Password => {
                self.password.set_secret(value);
                self.apply_password_buffers(core);
            }
            FieldId::PasswordConfirm => {
                self.password_confirm.set_secret(value);
                self.apply_password_buffers(core);
            }
            FieldId::WifiPassword => {
                self.wifi_password.set_secret(value);
                self.apply_wifi_to_core(core);
            }
            FieldId::Sysname => {
                let _ = core.set_hostname(value);
                self.refresh_from_core(core);
            }
            FieldId::Domain => {
                let _ = core.set_domain(value);
                self.refresh_from_core(core);
            }
            FieldId::Endpoint => {
                core.set_join_endpoint(value);
                core.regenerate_or_patch_nix();
                self.refresh_from_core(core);
            }
            FieldId::BundlePath => {
                core.join_bundle_path =
                    if value.trim().is_empty() { None } else { Some(value.to_owned()) };
                core.user_customized_nix = false;
                core.regenerate_or_patch_nix();
                self.refresh_from_core(core);
            }
            FieldId::Username => {
                core.first_user.username = value.to_owned();
                core.first_user.sync_home();
                core.user_customized_nix = false;
                core.regenerate_or_patch_nix();
                self.refresh_from_core(core);
            }
            FieldId::Uid => {
                self.uid = value.to_owned();
                if WizardCore::validate_uid(value).is_ok() {
                    let _ = core.set_first_user_uid(value);
                }
                self.revalidate_fields(core);
            }
            FieldId::WifiSsid => {
                self.wifi_ssid = value.to_owned();
                self.apply_wifi_to_core(core);
            }
            FieldId::StaticAddress => {
                if self.selected_nic < self.nics.len() {
                    self.nics[self.selected_nic].address = value.to_owned();
                    self.apply_nic_to_core(core, self.selected_nic);
                }
            }
            FieldId::StaticGateway => {
                if self.selected_nic < self.nics.len() {
                    self.nics[self.selected_nic].gateway = value.to_owned();
                    self.apply_nic_to_core(core, self.selected_nic);
                }
            }
            FieldId::StaticDns => {
                if self.selected_nic < self.nics.len() {
                    self.nics[self.selected_nic].dns = value.to_owned();
                    self.apply_nic_to_core(core, self.selected_nic);
                }
            }
            FieldId::RemoteIndex => {
                self.remote_index = value.to_owned();
                self.apply_package_source_to_core(core);
            }
            FieldId::RemoteIndexPath => {
                self.remote_index_path = value.to_owned();
                self.apply_package_source_to_core(core);
            }
            FieldId::RemotePubkey => {
                self.remote_pubkey = value.to_owned();
                self.apply_package_source_to_core(core);
            }
            FieldId::ErasePhrase => {
                self.erase_phrase = value.to_owned();
                core.set_reset_phrase(value);
                self.refresh_from_core(core);
            }
        }
        self.revalidate_fields(core);
    }

    pub fn insert_field_char(
        &mut self,
        core: &mut WizardCore,
        field: FieldId,
        cursor: usize,
        ch: char,
    ) -> usize {
        if field.is_secret() {
            match field {
                FieldId::Password => self.password.insert_char(cursor, ch),
                FieldId::PasswordConfirm => self.password_confirm.insert_char(cursor, ch),
                FieldId::WifiPassword => self.wifi_password.insert_char(cursor, ch),
                _ => {}
            }
            self.apply_field_to_core(core, field);
        } else {
            let text = self.field_plain(field);
            let mut chars: Vec<char> = text.chars().collect();
            let at = cursor.min(chars.len());
            chars.insert(at, ch);
            let updated: String = chars.into_iter().collect();
            self.set_field_any(core, field, &updated);
        }
        self.revalidate_fields(core);
        (cursor + 1).min(self.field_char_len(field))
    }

    pub fn backspace_field(
        &mut self,
        core: &mut WizardCore,
        field: FieldId,
        cursor: usize,
    ) -> usize {
        if cursor == 0 {
            return 0;
        }
        if field.is_secret() {
            match field {
                FieldId::Password => {
                    self.password.backspace(cursor);
                }
                FieldId::PasswordConfirm => {
                    self.password_confirm.backspace(cursor);
                }
                FieldId::WifiPassword => {
                    self.wifi_password.backspace(cursor);
                }
                _ => {}
            }
            self.apply_field_to_core(core, field);
        } else {
            let mut chars: Vec<char> = self.field_plain(field).chars().collect();
            let at = cursor.min(chars.len());
            if at > 0 {
                chars.remove(at - 1);
            }
            let updated: String = chars.into_iter().collect();
            self.set_field_any(core, field, &updated);
        }
        self.revalidate_fields(core);
        cursor.saturating_sub(1)
    }

    pub fn delete_field(
        &mut self,
        core: &mut WizardCore,
        field: FieldId,
        cursor: usize,
    ) -> usize {
        if field.is_secret() {
            match field {
                FieldId::Password => {
                    self.password.delete(cursor);
                }
                FieldId::PasswordConfirm => {
                    self.password_confirm.delete(cursor);
                }
                FieldId::WifiPassword => {
                    self.wifi_password.delete(cursor);
                }
                _ => {}
            }
            self.apply_field_to_core(core, field);
        } else {
            let mut chars: Vec<char> = self.field_plain(field).chars().collect();
            let at = cursor.min(chars.len());
            if at < chars.len() {
                chars.remove(at);
            }
            let updated: String = chars.into_iter().collect();
            self.set_field_any(core, field, &updated);
        }
        self.revalidate_fields(core);
        cursor
    }

    fn apply_field_to_core(&mut self, core: &mut WizardCore, field: FieldId) {
        match field {
            FieldId::Password | FieldId::PasswordConfirm => self.apply_password_buffers(core),
            FieldId::WifiPassword | FieldId::WifiSsid => self.apply_wifi_to_core(core),
            _ => {}
        }
    }

    fn apply_password_buffers(&mut self, core: &mut WizardCore) {
        let _ = core.set_first_user_password(
            self.password.expose_secret(),
            self.password_confirm.expose_secret(),
        );
        self.refresh_from_core(core);
    }

    fn apply_wifi_to_core(&mut self, core: &mut WizardCore) {
        let interface = core
            .network
            .nics
            .iter()
            .find(|nic| nic.kind == LinkKind::Wireless)
            .map(|nic| nic.name.clone());
        let Some(interface) = interface else {
            self.revalidate_fields(core);
            return;
        };
        let Some(nic) = core.network.nic_mut(&interface) else { return };
        let existing_scan =
            nic.wifi.as_ref().map(|wifi| wifi.scan_results.clone()).unwrap_or_default();
        let mut wifi = nic.wifi.clone().unwrap_or_default();
        wifi.ssid = self.wifi_ssid.clone();
        wifi.security = self.wifi_security;
        wifi.selected = !self.wifi_ssid.is_empty();
        wifi.password = if self.wifi_password.is_empty() {
            None
        } else {
            Some(self.wifi_password.clone())
        };
        wifi.scan_results = existing_scan;
        nic.wifi = Some(wifi);
        if self.wifi_password.is_empty() {
            core.secrets.clear_wifi_password(&interface);
        } else {
            core.secrets.set_wifi_password(&interface, self.wifi_password.expose_secret());
        }
        core.user_customized_nix = false;
        core.regenerate_or_patch_nix();
        self.refresh_from_core(core);
    }

    fn apply_nic_to_core(&mut self, core: &mut WizardCore, index: usize) {
        let Some(nic) = self.nics.get(index).cloned() else { return };
        let ipv4 = if nic.static_mode {
            let dns: Vec<String> = nic
                .dns
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect();
            Ipv4Mode::Static {
                address: nic.address.clone(),
                gateway: if nic.gateway.trim().is_empty() {
                    None
                } else {
                    Some(nic.gateway.clone())
                },
                dns,
            }
        } else {
            Ipv4Mode::Dhcp
        };
        let _ = core.set_nic_ipv4(&nic.name, ipv4);
        core.user_customized_nix = false;
        core.regenerate_or_patch_nix();
        self.refresh_from_core(core);
    }

    fn apply_package_source_to_core(&mut self, core: &mut WizardCore) {
        match self.package_source.clone() {
            PackageSource::LocalCatalog => {
                core.set_package_source_local();
            }
            PackageSource::RemoteSignedIndex { .. } => {
                let endpoint = self.remote_index.trim().to_owned();
                core.package_source.source =
                    PackageSource::RemoteSignedIndex { endpoint };
                core.package_source.index_path = if self.remote_index_path.trim().is_empty() {
                    None
                } else {
                    Some(self.remote_index_path.trim().to_owned())
                };
                core.package_source.pubkey_hex = if self.remote_pubkey.trim().is_empty() {
                    None
                } else {
                    Some(self.remote_pubkey.trim().to_ascii_lowercase())
                };
                core.package_source.verified = false;
                core.user_customized_nix = false;
                core.regenerate_or_patch_nix();
            }
        }
        self.refresh_from_core(core);
    }

    // ---- validation ----

    pub fn revalidate_fields(&mut self, core: &WizardCore) {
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
            FieldId::RemoteIndexPath,
            FieldId::RemotePubkey,
            FieldId::ErasePhrase,
        ] {
            if let Some(error) = self.validate_field(core, field) {
                errors.insert(field, error);
            }
        }
        self.field_errors = errors;
    }

    pub fn field_error(&self, field: FieldId) -> Option<&str> {
        self.field_errors.get(&field).map(String::as_str)
    }

    pub fn first_field_error(&self) -> Option<String> {
        self.field_errors.values().next().cloned()
    }

    pub fn validate_field(&self, core: &WizardCore, field: FieldId) -> Option<String> {
        match field {
            FieldId::Sysname => WizardCore::validate_hostname(&core.sysname).err(),
            FieldId::Domain => WizardCore::validate_domain(&core.domain).err(),
            FieldId::Endpoint => {
                if core.topology == TopologyChoice::JoinExistingDomain {
                    let endpoint = self.join_endpoints.first().cloned().unwrap_or_default();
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
                if core.topology == TopologyChoice::JoinExistingDomain
                    && core.join_method == EnrollmentMethod::OfflineBundle
                {
                    let path = core.join_bundle_path.as_deref().unwrap_or("");
                    if path.trim().is_empty() {
                        Some("offline enrollment bundle/URI is required".to_owned())
                    } else if path.starts_with("r9enroll://v1/") || path.starts_with("r9enroll://v2/") {
                        Some("legacy enrollment URIs are rejected; use r9enroll://".to_owned())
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
            FieldId::Username => WizardCore::validate_username(&self.username).err(),
            FieldId::Uid => WizardCore::validate_uid(&self.uid).err(),
            FieldId::Password => {
                if self.password.is_empty() && !self.password_set {
                    Some("password is required".to_owned())
                } else {
                    None
                }
            }
            FieldId::PasswordConfirm => {
                if self.password_confirm.is_empty() {
                    if self.password.is_empty() && !self.password_set {
                        None
                    } else {
                        Some("confirm the password".to_owned())
                    }
                } else if !self.password.matches(self.password_confirm.expose_secret()) {
                    Some("password confirmation does not match".to_owned())
                } else {
                    None
                }
            }
            FieldId::WifiSsid | FieldId::WifiPassword => self.validate_wifi_field(core, field),
            FieldId::StaticAddress => {
                let nic = self.active_nic()?;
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
                let nic = self.active_nic()?;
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
                let nic = self.active_nic()?;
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
                if matches!(self.package_source, PackageSource::RemoteSignedIndex { .. }) {
                    let value = self.remote_index.trim();
                    if value.is_empty() {
                        Some("remote package source endpoint is required".to_owned())
                    } else if value.bytes().any(|byte| byte < 0x21 || byte == 0x7f) {
                        Some("remote source endpoint must not contain whitespace".to_owned())
                    } else if endpoint_has_credentials(value) {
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
            FieldId::RemoteIndexPath => {
                if matches!(self.package_source, PackageSource::RemoteSignedIndex { .. })
                    && self.remote_index_path.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
                {
                    Some("remote index path must not contain control bytes".to_owned())
                } else {
                    None
                }
            }
            FieldId::RemotePubkey => {
                if matches!(self.package_source, PackageSource::RemoteSignedIndex { .. }) {
                    let value = self.remote_pubkey.trim();
                    if !value.is_empty()
                        && (value.len() != 64
                            || !value.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    {
                        Some("index public key must be 64 hex characters".to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            FieldId::ErasePhrase => {
                if self.reentry
                    && !self.erase_phrase.is_empty()
                    && self.erase_phrase != RESET_CONFIRM_PHRASE
                {
                    Some("type ERASE exactly to confirm destructive reset".to_owned())
                } else {
                    None
                }
            }
        }
    }

    fn validate_wifi_field(&self, core: &WizardCore, field: FieldId) -> Option<String> {
        let nic = core.network.nics.iter().find(|nic| nic.kind == LinkKind::Wireless)?;
        let wifi = nic.wifi.as_ref()?;
        if !wifi.selected && wifi.ssid.is_empty() && self.wifi_password.is_empty() {
            return None;
        }
        let password = if self.wifi_password.is_empty() {
            None
        } else {
            Some(self.wifi_password.expose_secret().to_owned())
        };
        let g_security = to_g_wifi_security(self.wifi_security);
        let error = WifiSettings::new(&wifi.ssid, g_security, password.as_deref()).err();
        match field {
            FieldId::WifiSsid => {
                if wifi.ssid.trim().is_empty() {
                    Some("SSID is required for Wi-Fi".to_owned())
                } else if error.as_ref().is_some_and(|err| err.contains("ssid")) {
                    error
                } else {
                    None
                }
            }
            FieldId::WifiPassword => error.filter(|err| !err.contains("ssid")),
            _ => None,
        }
    }

    pub fn validate_dependencies(&self, core: &WizardCore) -> Result<(), String> {
        core.validate_layer1_contributor_closure()
    }

    // ---- desktop controls ----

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

    fn apply_desktop_parsed(&mut self, core: &mut WizardCore, raw: RawDesktopSettings) -> Result<(), String> {
        core.update_desktop_settings(|current| *current = raw.clone())?;
        self.refresh_from_core(core);
        Ok(())
    }

    pub fn activate_desktop_control(
        &mut self,
        core: &mut WizardCore,
        cursor: usize,
    ) -> Result<(), String> {
        let controls = self.desktop_controls();
        let Some(control) = controls.get(cursor) else { return Ok(()) };
        let path = control.path.clone();
        match control.kind {
            DesktopControlKind::Bool => {
                let new_value = if control.value == "true" { "false" } else { "true" };
                self.apply_desktop_value(core, &path, new_value)?;
            }
            DesktopControlKind::Enum(values) => {
                let index =
                    values.iter().position(|value| *value == control.value).unwrap_or(0);
                let new_value = values[(index + 1) % values.len()];
                self.apply_desktop_value(core, &path, new_value)?;
            }
            DesktopControlKind::Int => {
                if let Ok(value) = control.value.parse::<i64>() {
                    self.apply_desktop_value(core, &path, &(value + 1).to_string())?;
                } else {
                    self.begin_desktop_edit(&path);
                }
            }
            DesktopControlKind::Str | DesktopControlKind::List => {
                self.begin_desktop_edit(&path);
            }
        }
        Ok(())
    }

    pub fn adjust_desktop_control(
        &mut self,
        core: &mut WizardCore,
        cursor: usize,
        delta: i64,
    ) -> Result<(), String> {
        let controls = self.desktop_controls();
        let Some(control) = controls.get(cursor) else { return Ok(()) };
        let path = control.path.clone();
        match control.kind {
            DesktopControlKind::Int => {
                let value = control.value.parse::<i64>().unwrap_or(0).saturating_add(delta);
                self.apply_desktop_value(core, &path, &value.to_string())?;
            }
            DesktopControlKind::Enum(values) if delta != 0 && !values.is_empty() => {
                let len = values.len() as i64;
                let index =
                    values.iter().position(|value| *value == control.value).unwrap_or(0) as i64;
                let next = (index + delta).rem_euclid(len) as usize;
                self.apply_desktop_value(core, &path, values[next])?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Set a desktop control back to a literal value by row (used to undo the
    /// first click of a double-click before entering text edit mode).
    pub fn set_desktop_control_value(
        &mut self,
        core: &mut WizardCore,
        cursor: usize,
        value: &str,
    ) -> Result<(), String> {
        let controls = self.desktop_controls();
        let Some(control) = controls.get(cursor) else { return Ok(()) };
        let path = control.path.clone();
        self.apply_desktop_value(core, &path, value)
    }

    fn apply_desktop_value(
        &mut self,
        core: &mut WizardCore,
        path: &str,
        value: &str,
    ) -> Result<(), String> {
        let mut raw = self.desktop_raw.clone();
        apply_desktop_leaf(&mut raw, path, value)?;
        self.apply_desktop_parsed(core, raw)
    }

    pub fn begin_desktop_edit(&mut self, path: &str) {
        let controls = self.desktop_controls();
        if let Some(control) = controls.into_iter().find(|control| control.path == path) {
            let initial = if control.value == "(unset)" { String::new() } else { control.value };
            self.desktop_edit = Some(DesktopEdit { path: path.to_owned(), text: initial });
            self.desktop_edit_error = None;
        }
    }

    pub fn update_desktop_edit_text(
        &mut self,
        core: &mut WizardCore,
        text: &str,
    ) -> Result<(), String> {
        let Some(edit) = self.desktop_edit.clone() else { return Ok(()) };
        let result = self.try_apply_desktop_value(core, &edit.path, text);
        self.desktop_edit =
            Some(DesktopEdit { path: edit.path, text: text.to_owned() });
        match result {
            Ok(()) => {
                self.desktop_edit_error = None;
                Ok(())
            }
            Err(error) => {
                self.desktop_edit_error = Some(error.clone());
                Err(error)
            }
        }
    }

    pub fn commit_desktop_edit(&mut self, core: &mut WizardCore) -> Result<(), String> {
        let Some(edit) = self.desktop_edit.clone() else { return Ok(()) };
        let result = self.try_apply_desktop_value(core, &edit.path, &edit.text);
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

    fn try_apply_desktop_value(
        &mut self,
        core: &mut WizardCore,
        path: &str,
        value: &str,
    ) -> Result<(), String> {
        let mut raw = self.desktop_raw.clone();
        apply_desktop_leaf(&mut raw, path, value)?;
        let settings = validate(&raw).map_err(|error| format!("services.desktop.{path}: {error}"))?;
        core.update_desktop_settings(|current| *current = raw.clone())?;
        self.desktop_settings = settings;
        self.refresh_from_core(core);
        Ok(())
    }

    pub fn restore_desktop_raw(&mut self, core: &mut WizardCore, raw: RawDesktopSettings) {
        if core.update_desktop_settings(|current| *current = raw).is_ok() {
            self.cancel_desktop_edit();
            self.refresh_from_core(core);
        }
    }

    pub fn activate_rio_control(
        &mut self,
        core: &mut WizardCore,
        cursor: usize,
    ) -> Result<(), String> {
        match cursor % 4 {
            0 => {
                let vdbar = !core.desktop.vdbar_enable;
                let workspaces = core.desktop.local_workspaces;
                core.set_virtual_desktops(vdbar, workspaces)?;
            }
            1 => {
                let workspaces = match core.desktop.local_workspaces {
                    4 => 6,
                    6 => 8,
                    8 => 2,
                    _ => 4,
                };
                let vdbar = core.desktop.vdbar_enable;
                core.set_virtual_desktops(vdbar, workspaces)?;
            }
            2 => {
                let enable = !core.contributor_enabled("desktop-bar");
                let mut bar = core.desktop.bar.clone();
                bar.enable = enable;
                core.set_desktop_bar(bar)?;
            }
            _ => {
                let position = match core.desktop.bar.position.as_str() {
                    "br" => "bl",
                    "bl" => "tr",
                    "tr" => "tl",
                    _ => "br",
                }
                .to_owned();
                let enable = core.contributor_enabled("desktop-bar");
                let mut bar = core.desktop.bar.clone();
                bar.enable = enable;
                bar.position = position;
                core.set_desktop_bar(bar)?;
            }
        }
        self.refresh_from_core(core);
        Ok(())
    }

    pub fn reset_desktop(&mut self, core: &mut WizardCore) {
        let _ = core.update_desktop_settings(|raw| *raw = RawDesktopSettings::default());
        let _ = core.set_virtual_desktops(true, 4);
        let mut bar = DesktopBarSpec {
            enable: false,
            position: "br".to_owned(),
            separator: " | ".to_owned(),
            width: 0,
            date_format: "%Y-%m-%d %H:%M".to_owned(),
            show_sysstat: true,
            show_swap: true,
        };
        bar.enable = false;
        let _ = core.set_desktop_bar(bar);
        core.desktop.auto_launch = vec!["acme".to_owned()];
        core.refresh_nics_from_hardware();
        core.user_customized_nix = false;
        core.regenerate_or_patch_nix();
        self.refresh_from_core(core);
    }

    // ---- network / package source ----

    pub fn select_nic(&mut self, index: usize) {
        if index < self.nics.len() {
            self.selected_nic = index;
        }
    }

    pub fn toggle_nic_dhcp(&mut self, core: &mut WizardCore, index: usize) {
        let Some(nic) = self.nics.get_mut(index) else { return };
        if nic.dhcp_v4 {
            nic.dhcp_v4 = false;
            nic.static_mode = true;
        } else {
            nic.dhcp_v4 = true;
            nic.static_mode = false;
        }
        self.apply_nic_to_core(core, index);
    }

    pub fn toggle_nic_ipv6(&mut self, core: &mut WizardCore, index: usize) {
        let Some(nic) = self.nics.get(index).cloned() else { return };
        let slaac = !nic.ipv6_slaac;
        let ra = !nic.ipv6_ra;
        let link = core
            .network
            .nics
            .iter()
            .find(|candidate| candidate.name == nic.name)
            .map(|candidate| candidate.ipv6_link_local)
            .unwrap_or(true);
        let _ = core.set_nic_ipv6(&nic.name, slaac, ra, link);
        self.refresh_from_core(core);
    }

    pub fn toggle_nic_static(&mut self, core: &mut WizardCore, index: usize) {
        let Some(nic) = self.nics.get_mut(index) else { return };
        nic.static_mode = !nic.static_mode;
        nic.dhcp_v4 = !nic.static_mode;
        self.apply_nic_to_core(core, index);
    }

    pub fn scan_wifi(
        &mut self,
        core: &mut WizardCore,
        integration: &mut dyn NetworkIntegration,
    ) -> Result<String, String> {
        let Some(interface) = self.wireless_nic_name() else {
            self.wifi_scan_status = "no wireless interface".to_owned();
            return Err("no wireless interface".to_owned());
        };
        let entries = core.scan_wifi(&interface, integration)?;
        self.wifi_scan_status = format!("{} Wi-Fi network(s) found", entries.len());
        self.refresh_from_core(core);
        Ok(self.wifi_scan_status.clone())
    }

    pub fn select_wifi(&mut self, core: &mut WizardCore, index: usize) -> Result<(), String> {
        let Some(entry) = self.wifi_networks.get(index).cloned() else { return Ok(()) };
        self.selected_wifi = Some(index);
        self.wifi_ssid = entry.ssid.clone();
        self.wifi_security = entry.security;
        self.wifi_password = SecretString::default();
        self.apply_wifi_to_core(core);
        Ok(())
    }

    pub fn cycle_wifi_security(&mut self, core: &mut WizardCore) {
        self.wifi_security = match self.wifi_security {
            WifiSecurity::Open => WifiSecurity::Wpa2Psk,
            WifiSecurity::Wpa2Psk => WifiSecurity::Wpa3Sae,
            WifiSecurity::Wpa3Sae => WifiSecurity::Wpa2Wpa3,
            WifiSecurity::Wpa2Wpa3 => WifiSecurity::Open,
        };
        self.apply_wifi_to_core(core);
    }

    pub fn check_connectivity(
        &mut self,
        core: &mut WizardCore,
        integration: &mut dyn NetworkIntegration,
    ) -> Result<String, String> {
        core.check_connectivity(integration)?;
        self.refresh_from_core(core);
        Ok(self.check_connectivity_status_text())
    }

    pub fn check_connectivity_status_text(&self) -> String {
        format!(
            "{} | route {} | {}",
            self.connectivity.summary(),
            self.route_precedence_label(),
            self.nics
                .iter()
                .map(|nic| {
                    let mode = if nic.static_mode { "static" } else if nic.dhcp_v4 { "dhcp" } else { "none" };
                    format!("{} {} ipv4={} ipv6_slaac={}", nic.name, if nic.wireless { "wireless" } else { "wired" }, mode, nic.ipv6_slaac)
                })
                .collect::<Vec<_>>()
                .join("; ")
        )
    }

    pub fn cycle_package_source(&mut self, core: &mut WizardCore) -> Result<(), String> {
        match self.package_source {
            PackageSource::LocalCatalog => {
                let endpoint = if self.remote_index.trim().is_empty() {
                    "https://packages.r9.example/index".to_owned()
                } else {
                    self.remote_index.trim().to_owned()
                };
                let index_path = if self.remote_index_path.trim().is_empty() {
                    None
                } else {
                    Some(self.remote_index_path.trim().to_owned())
                };
                let pubkey = if self.remote_pubkey.trim().is_empty() {
                    None
                } else {
                    Some(self.remote_pubkey.trim())
                };
                core.set_remote_package_source(&endpoint, index_path.as_deref(), pubkey)?;
                self.remote_index = endpoint;
            }
            PackageSource::RemoteSignedIndex { .. } => {
                core.set_package_source_local();
            }
        }
        self.refresh_from_core(core);
        Ok(())
    }

    // ---- contributors / packages / cascade ----

    pub fn toggle_service(&mut self, core: &mut WizardCore, id: &str) -> Result<(), String> {
        let enabled = core.contributor_enabled(id);
        core.set_contributor_enabled(id, !enabled)?;
        self.refresh_from_core(core);
        Ok(())
    }

    pub fn request_package_toggle(
        &mut self,
        core: &mut WizardCore,
        package_id: &str,
    ) -> Result<Option<CascadeOutcome>, String> {
        let source_tree = pkgs::allowed_in_layer(package_id, "source");
        let selected = if source_tree {
            core.effective_source_trees().contains(package_id)
        } else {
            core.effective_system_packages().contains(package_id)
        };
        if !selected {
            if source_tree {
                core.select_source_tree(package_id)?;
            } else {
                core.select_package(package_id)?;
            }
            self.refresh_from_core(core);
            return Ok(Some(CascadeOutcome {
                package_id: package_id.to_owned(),
                removed_services: Vec::new(),
                removed_autostart: Vec::new(),
            }));
        }
        let outcome = if source_tree {
            core.deselect_source_tree(package_id)
        } else {
            core.deselect_package(package_id)
        };
        match outcome {
            Ok(outcome) => {
                self.refresh_from_core(core);
                Ok(Some(outcome.into()))
            }
            Err(warning) => {
                core.last_dependency_warning = Some(warning);
                self.refresh_from_core(core);
                Ok(None)
            }
        }
    }

    pub fn confirm_dialog(
        &mut self,
        core: &mut WizardCore,
        cont: bool,
    ) -> Result<Option<CascadeOutcome>, String> {
        if !cont {
            core.cancel_pending_deselection();
            self.refresh_from_core(core);
            return Ok(None);
        }
        let Some(warning) = core.last_dependency_warning.clone() else {
            self.refresh_from_core(core);
            return Ok(None);
        };
        let source_tree = pkgs::allowed_in_layer(&warning.package, "source");
        let outcome = if source_tree {
            core.confirm_source_tree_deselection(&warning.package)?
        } else {
            core.confirm_package_deselection(&warning.package)?
        };
        self.refresh_from_core(core);
        Ok(Some(outcome.into()))
    }

    // ---- auto-start / placements ----

    pub fn toggle_autostart_app(
        &mut self,
        core: &mut WizardCore,
        app_id: &str,
    ) -> Result<(), String> {
        if core.auto_start_enabled(app_id) {
            core.deselect_auto_start_app(app_id)?;
        } else {
            core.select_auto_start_app(app_id)?;
        }
        self.refresh_from_core(core);
        Ok(())
    }

    pub fn editor_apps(&self) -> Vec<EditorApp> {
        catalog::auto_start_apps()
            .iter()
            .filter(|app| self.autostart_selected.contains(app.id))
            .map(|app| EditorApp::new(app.id, app.display_name, app.command, app.package))
            .collect()
    }

    pub fn selected_autostart_apps(&self) -> Vec<AutoStartApp> {
        self.catalog
            .autostart_apps()
            .into_iter()
            .filter(|app| self.autostart_selected.contains(&app.id))
            .collect()
    }

    pub fn save_positions_windows(
        &mut self,
        core: &mut WizardCore,
        windows: Vec<StartupWindow>,
    ) -> Result<(), String> {
        let apps: Vec<EditorApp> = self
            .catalog
            .autostart_apps()
            .into_iter()
            .map(|app| EditorApp::new(app.id, app.name, app.command, app.package))
            .collect();
        let mut placements = Vec::with_capacity(windows.len());
        for (index, window) in windows.iter().enumerate() {
            placements.push(placement_from_startup_window(window, &apps, index as u32)?);
        }
        core.set_startup_placements(placements)?;
        self.refresh_from_core(core);
        Ok(())
    }

    pub fn save_positions_placements(
        &mut self,
        core: &mut WizardCore,
        placements: Vec<StartupPlacement>,
    ) -> Result<(), String> {
        core.set_startup_placements(placements)?;
        self.refresh_from_core(core);
        Ok(())
    }

    // ---- destructive confirmation / commit ----

    pub fn toggle_reset_ack(&mut self, core: &mut WizardCore) {
        let next = !core.reset_ack_checkbox;
        core.set_reset_acknowledged(next);
        self.refresh_from_core(core);
    }

    pub fn can_commit(&self, core: &WizardCore) -> Result<(), String> {
        if !core.reset_ack_checkbox {
            return Err("check the destructive factory-reset authorization box".to_owned());
        }
        if core.reset_phrase_required()
            && core.reset_confirm_phrase.trim() != RESET_CONFIRM_PHRASE
        {
            return Err("type ERASE exactly to confirm destructive reinstall".to_owned());
        }
        if let Some(error) = core.identity_errors().into_iter().next() {
            return Err(error);
        }
        if let Some(error) = self.first_field_error() {
            return Err(error);
        }
        if let Some(error) = &self.desktop_error {
            return Err(error.clone());
        }
        core.validate_layer1_contributor_closure()?;
        core.validate_install_readiness()?;
        core.secret_safety_check()?;
        Ok(())
    }

    /// Authorize the destructive reset in `WizardCore` and validate layers
    /// 1/2/readiness before the staging phase.
    pub fn prepare_commit(&mut self, core: &mut WizardCore) -> Result<(), String> {
        if let Err(error) = core.confirm_destructive_reset(
            self.confirm_checkbox,
            &self.erase_phrase,
        ) {
            self.refresh_from_core(core);
            return Err(format!("authorization: {error}"));
        }
        core.regenerate_or_patch_nix();
        if let Err(error) = core.validate_layer1_contributor_closure() {
            self.refresh_from_core(core);
            return Err(error);
        }
        if let Err(error) = core.validate_install_readiness() {
            self.refresh_from_core(core);
            return Err(error);
        }
        if let Err(error) = core.validate_layer2_nixcfg() {
            self.refresh_from_core(core);
            return Err(error);
        }
        if let Err(error) = core.validate_layer4_builtin() {
            self.refresh_from_core(core);
            return Err(error);
        }
        if let Err(error) = core.secret_safety_check() {
            self.refresh_from_core(core);
            return Err(error);
        }
        self.refresh_from_core(core);
        Ok(())
    }

    pub fn summary_lines(&self, core: &WizardCore) -> Vec<String> {
        let review = core.review();
        let mut out = Vec::new();
        out.push(format!(
            "topology: {}  hostname: {}.{}",
            review.topology, review.sysname, review.domain
        ));
        out.push(format!(
            "first user: {} (UID {}) [secret sealed, not in Nix]",
            review.first_user.username, review.first_user.uid
        ));
        let network_summary = core.network.redacted_summary();
        out.push(format!(
            "network: {} (route {})",
            if network_summary.is_empty() {
                "none probed".to_owned()
            } else {
                network_summary.join("; ")
            },
            self.route_precedence_label()
        ));
        out.push(format!(
            "services: {}",
            if review.enabled_contributors.is_empty() {
                "(none)".to_owned()
            } else {
                review.enabled_contributors.join(", ")
            }
        ));
        let apps: Vec<String> = self
            .selected_autostart_apps()
            .into_iter()
            .map(|app| app.name)
            .collect();
        out.push(format!(
            "auto-start: {} ({} startupWindows)",
            if apps.is_empty() { "(none)".to_owned() } else { apps.join(", ") },
            review.startup_windows.len()
        ));
        if review.desktop_changes.is_empty() {
            out.push("desktop: defaults unchanged".to_owned());
        } else {
            for change in &review.desktop_changes {
                out.push(format!(
                    "desktop: {} = {} (default {})",
                    change.option_path, change.value, change.default_value
                ));
            }
        }
        let storage = &review.storage;
        let disk = storage
            .target_disk
            .as_ref()
            .map(|target| {
                format!(
                    "{} ({})",
                    target,
                    storage.disk_model.as_deref().unwrap_or("unknown model")
                )
            })
            .unwrap_or_else(|| "ram-ephemeral (diskless)".to_owned());
        out.push(format!(
            "storage: {}; {} planned partition(s); preserves installer generation: {}; new generation {} default boot {}",
            disk,
            storage.layout.len(),
            storage.preserves_installer_generation,
            storage.new_generation_id,
            storage.default_boot_generation
        ));
        out.push(format!("secrets absent from Nix: {}", review.secrets_absent_from_nix));
        out.push(format!(
            "packages: {} effective ({} explicit, {} inherited); sources: {} ({} explicit)",
            review.effective_packages.len(),
            review.explicit_packages.len(),
            review.inherited_packages.len(),
            review.effective_source_trees.len(),
            review.explicit_source_trees.len()
        ));
        out.push(format!(
            "explicit packages: {}",
            if review.explicit_packages.is_empty() {
                "(none)".to_owned()
            } else {
                review.explicit_packages.join(", ")
            }
        ));
        out.push(format!(
            "inherited packages: {}",
            if review.inherited_packages.is_empty() {
                "(none)".to_owned()
            } else {
                review.inherited_packages.join(", ")
            }
        ));
        out.push(format!(
            "explicit source trees: {}; inherited source trees: {}",
            if review.explicit_source_trees.is_empty() {
                "(none)".to_owned()
            } else {
                review.explicit_source_trees.join(", ")
            },
            if review.inherited_source_trees.is_empty() {
                "(none)".to_owned()
            } else {
                review.inherited_source_trees.join(", ")
            }
        ));
        for warning in core.role_warnings() {
            out.push(format!("warning: {warning}"));
        }
        out
    }
}

// ---- conversion helpers ----

pub fn placement_from_startup_window(
    window: &StartupWindow,
    apps: &[EditorApp],
    z_order: u32,
) -> Result<StartupPlacement, String> {
    let geometry = match (&window.x, &window.y, &window.width, &window.height) {
        (
            r9_nixcfg::r9_desktop_config::GeometryValue::Text(x),
            r9_nixcfg::r9_desktop_config::GeometryValue::Text(y),
            r9_nixcfg::r9_desktop_config::GeometryValue::Text(w),
            r9_nixcfg::r9_desktop_config::GeometryValue::Text(h),
        ) => {
            if let (Some(x), Some(y), Some(w), Some(h)) = (
                parse_percent(x),
                parse_percent(y),
                parse_percent(w),
                parse_percent(h),
            ) {
                PlacementGeometry::Normalized {
                    x_pct: x,
                    y_pct: y,
                    width_pct: w,
                    height_pct: h,
                }
            } else {
                // Anchored/full text geometry: resolve on the reference preview
                // canvas and keep the exact percentage result lossless enough
                // for the model's normalized representation.
                let rect = crate::layout_editor::resolve_startup_rect(1920, 1080, window);
                PlacementGeometry::Pixels {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                }
            }
        }
        (
            r9_nixcfg::r9_desktop_config::GeometryValue::Px(x),
            r9_nixcfg::r9_desktop_config::GeometryValue::Px(y),
            r9_nixcfg::r9_desktop_config::GeometryValue::Px(w),
            r9_nixcfg::r9_desktop_config::GeometryValue::Px(h),
        ) => PlacementGeometry::Pixels { x: *x, y: *y, width: *w, height: *h },
        _ => return Err("startup window mixes pixel and normalized geometry units".to_owned()),
    };
    let app_id = apps
        .iter()
        .find(|app| app.command == window.command || app.id == window.command)
        .map(|app| app.id.clone());
    let mut placement = StartupPlacement::new(
        app_id,
        window.command.clone(),
        window.label.clone(),
        window.workspace,
        geometry,
    );
    placement.set_z_order(z_order);
    placement.validate()?;
    Ok(placement)
}

pub fn startup_window_from_placement(placement: &StartupPlacement) -> Result<StartupWindow, String> {
    placement.to_startup_window()
}

fn parse_percent(text: &str) -> Option<u8> {
    let digits = text.trim().strip_suffix('%')?;
    digits.parse::<u8>().ok().filter(|value| *value <= 100)
}

fn endpoint_has_credentials(endpoint: &str) -> bool {
    if let Some((_, rest)) = endpoint.split_once("://")
        && rest.split('/').next().is_some_and(|authority| authority.contains('@'))
    {
        return true;
    }
    endpoint.contains("password=") || endpoint.contains("token=")
}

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
    let parse_int = |value: &str| {
        value.trim().parse::<i64>().map_err(|_| format!("{path}: expected integer"))
    };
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
        "theme.window.cornerRadius" => raw.theme_window_corner_radius = parse_int(value)?,
        "theme.window.bevel.enable" => raw.theme_window_bevel_enable = parse_bool(value)?,
        "theme.menu.cornerRadius" => raw.theme_menu_corner_radius = parse_int(value)?,
        "theme.menu.itemCornerRadius" => raw.theme_menu_item_corner_radius = parse_int(value)?,
        "theme.menu.itemGap" => raw.theme_menu_item_gap = parse_int(value)?,
        "theme.menu.itemInset" => raw.theme_menu_item_inset = parse_int(value)?,
        "theme.menu.itemBevel.enable" => raw.theme_menu_item_bevel_enable = parse_bool(value)?,
        "theme.menu.itemBevel.thickness" => raw.theme_menu_item_bevel_thickness = parse_int(value)?,
        "theme.scrollbar.trackCornerRadius" => raw.theme_scrollbar_track_corner_radius = parse_int(value)?,
        "theme.scrollbar.thumbCornerRadius" => raw.theme_scrollbar_thumb_corner_radius = parse_int(value)?,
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
        "shell.font.fallbackPaths" => raw.font_fallback_paths = split_list(value),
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
        "ornaments.enable" => raw.ornaments_enable = parse_bool(value)?,
        "ornaments.dwellDelayMs" => raw.ornaments_dwell_delay_ms = parse_int(value)?,
        "ornaments.growthTickMs" => raw.ornaments_growth_tick_ms = parse_int(value)?,
        "ornaments.defaultTheme" => raw.ornaments_default_theme = value.trim().to_owned(),
        "ornaments.pillarLedges" => raw.ornaments_pillar_ledges = value.trim().to_owned(),
        "ornaments.pillarFade" => raw.ornaments_pillar_fade = value.trim().to_owned(),
        "ornaments.vineSway" => raw.ornaments_vine_sway = parse_bool(value)?,
        _ => return Err(format!("unknown services.desktop leaf {path}")),
    }
    Ok(())
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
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
        "background.fit" => {
            DesktopControlKind::Enum(&["cover", "fill", "contain", "fit", "stretch", "center", "tile"])
        }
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

fn to_g_wifi_security(security: WifiSecurity) -> GWifiSecurity {
    match security {
        WifiSecurity::Open => GWifiSecurity::Open,
        WifiSecurity::Wpa2Psk | WifiSecurity::Wpa2Wpa3 => GWifiSecurity::Wpa2,
        WifiSecurity::Wpa3Sae => GWifiSecurity::Wpa3,
    }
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

/// Build the paragraph text for a page without touching any state.
pub fn welcome_lines(core: &WizardCore) -> Vec<String> {
    let mut lines = vec![
        "This first-boot wizard configures a complete Plan r9 node: identity, first user, networking, desktop, services, packages and auto-start.".to_owned(),
        "No mutation happens on this page.".to_owned(),
        "Nothing is changed while you browse or edit. Applying at step 9 validates and stages the new generation before any destructive work begins.".to_owned(),
        "The installer never adopts an authenticated node: credentials, configuration and user data are not reused from a previous installation.".to_owned(),
        core.reset_warning_text(),
    ];
    if core.is_reentry() {
        lines.push(format!(
            "You will be asked to type {} at the final confirmation step.",
            RESET_CONFIRM_FOR_UI
        ));
    }
    lines
}

const RESET_CONFIRM_FOR_UI: &str = RESET_CONFIRM_PHRASE;

pub fn summary_paragraph_for_page(page: Page) -> &'static str {
    match page {
        Page::Welcome => "",
        Page::Identity => "Windows and identity are generated fresh for this node; join imports an authority-issued bundle/URI instead of creating a CA.",
        Page::UserNetwork => "Passwords and Wi-Fi PSKs stay in protected memory and are never placed in Nix, previews, logs or URLs.",
        Page::Desktop => "Controls are generated from the services.desktop schema; review lists every value changed from defaults.",
        Page::Services => "Selecting a service inherits its required packages and source trees from the shared catalog.",
        Page::Packages => "Deselecting a required program warns naming every affected service and cascades service deselection on Continue.",
        Page::AutoStart => "Selected auto-start apps are represented in startupWindows; Positions opens the pure mock-rio layout editor.",
        Page::Review => "Exact generated hardware.nix and configuration.nix with no secrets; storage layout and changed desktop values.",
        Page::Commit => "Explicit factory-reset authorization is required; validation and staging failures are shown before any erase.",
    }
}

pub fn ascii_wrap(text: &str, max_chars: usize) -> Vec<String> {
    super::text::wrap_text(text, max_chars)
}
