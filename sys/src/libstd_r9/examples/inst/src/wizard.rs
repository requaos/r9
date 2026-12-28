#![forbid(unsafe_code)]

//! Pure `WizardCore` state machine for the Plan r9 installer.
//!
//! The core performs no I/O except when explicitly asked to stage files: it
//! plans partitions, derives the package/source closure from the shared
//! catalog, synthesizes `hardware.nix` and `configuration.nix`, validates
//! them through `r9-nixcfg`, and exposes the staging/factory-reset contracts.
//! Both frontends drive this same state machine.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crypto::mac::Blake3;
use r9_nixcfg::r9_desktop_config::{
    self, ColorRole, DesktopSettings, FontSource, GeometryValue, RawDesktopSettings, StartupWindow,
};
use r9_nixcfg::pkgs;
use r9_nixcfg::schema::{
    Arch, AudioMuxSpec, AudioRole, AuthorityMode, AuthoritySpec, BootDebugSpec, BootLoaderSpec,
    BootRootSpec, BootSwapSpec, ChatSpec, CpuRole, CrlsyncSpec, DesktopBarSpec, DesktopFbconsSpec,
    DesktopPlumberSpec, DesktopRole, DiscoverSpec, DmzRoles, EnrollsrvSpec, EnrollmentMethod,
    EnvironmentSpec, FactotumSpec, FossilRole, Gfx05Spec, GitSpec, GpuRole,
    HardwareSpec, JoinSpec, MigrationMode, MigrationSpec, NodeSpec, PrincipalSpec, ProgramsSpec,
    R9SlRole, RbacSpec, RcSpec, RexecSpec, RoadsSpec, SecuritySpec, ServiceRoles, StarshipSpec,
    ToolchainSpec, UnlockPolicy, UpasImapSpec, UpasSpec, UserSpec, UsersSpec, VentiRole, WebfsSpec,
};
use r9_nixcfg::{
    EvaluatedGeneration, MemoryLoader, NixValue, StdFsLoader, emit_configuration_nix,
    evaluate_node_config, format_nix_value, patch_nix_attr_lossless,
};

use crate::catalog::{
    self, ClosureUnitBinaryChecker, DependencyWarning, DeselectionOutcome, PackageClosure,
    PackageIndexResolver, PackageRow, PreErasurePackageStager, SourceRow, StagedInstall,
    StagingContract, TestPackageStager, UnitBinaryChecker,
};
use crate::model::{
    CleanupItem, ConnectivityStatus, DesktopChange, DesktopUiState, FirstUserConfig, InstallReview,
    Ipv4Mode, LinkKind as NicLinkKind, NetworkIntegration, NetworkState, NicConfig, PackageSource,
    PackageSourceState, StartupPlacement, StorageReview, WifiScanEntry,
    WifiSecurity,
};
use crate::secret::{SecretString, WizardSecrets};

pub use crate::catalog::{
    ContributorRecord, PackageClosure as WizardPackageClosure, StagingContract as WizardStaging,
};
pub use crate::model::{
    DesktopUiState as WizardDesktopState, FirstUserConfig as WizardFirstUser,
    NetworkState as WizardNetworkState, StartupPlacement as WizardPlacement,
};

pub const DEFAULT_STAGE_DIR: &str = "/tmp/inst-stage";
pub const STATE_VERSION: &str = "2026.12";
pub const ALIGN_8K: u64 = 8192;
pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
/// Plan r9's safe ceiling for one `exec` argv element.
pub const MAX_SAFE_ARGV_LEN: usize = 96;
/// Typed confirmation phrase required on `gen-0000` re-entry.
pub const RESET_CONFIRM_PHRASE: &str = "ERASE";

/// The 32-word phonetic table (5 bits per word) used for the 4-word SAS.
pub const SAS_WORDS: [&str; 32] = [
    "ACME", "ARENA", "ATLAS", "BEACON", "BLAKE", "CAP", "CERT", "CHORD", "EPOCH", "FACT", "FID",
    "FOSSIL", "GLENDA", "GPU", "LEASE", "MESH", "MOUNT", "NOISE", "NVRAM", "PIPE", "PLUMB",
    "QUARTZ", "RIO", "ROAR", "RUNE", "SCORE", "SLAB", "SNARF", "STREAM", "VAULT", "VENTI", "VENUS",
];

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WizardStep {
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

impl WizardStep {
    pub const ALL: [WizardStep; 9] = [
        WizardStep::Welcome,
        WizardStep::Identity,
        WizardStep::UserNetwork,
        WizardStep::Desktop,
        WizardStep::Services,
        WizardStep::Packages,
        WizardStep::AutoStart,
        WizardStep::Review,
        WizardStep::Commit,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Welcome => "1. Welcome & Reset Warning",
            Self::Identity => "2. Identity & Domain Topology",
            Self::UserNetwork => "3. First User & Networking",
            Self::Desktop => "4. Desktop Appearance",
            Self::Services => "5. Services",
            Self::Packages => "6. Packages & Source Trees",
            Self::AutoStart => "7. Auto-Start & Layout",
            Self::Review => "8. Storage & Generation Review",
            Self::Commit => "9. Confirm & Commit",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Welcome => Self::Identity,
            Self::Identity => Self::UserNetwork,
            Self::UserNetwork => Self::Desktop,
            Self::Desktop => Self::Services,
            Self::Services => Self::Packages,
            Self::Packages => Self::AutoStart,
            Self::AutoStart => Self::Review,
            Self::Review => Self::Commit,
            Self::Commit => Self::Commit,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Welcome | Self::Identity => Self::Welcome,
            Self::UserNetwork => Self::Identity,
            Self::Desktop => Self::UserNetwork,
            Self::Services => Self::Desktop,
            Self::Packages => Self::Services,
            Self::AutoStart => Self::Packages,
            Self::Review => Self::AutoStart,
            Self::Commit => Self::Review,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TopologyChoice {
    CompanySeedDa,
    StandaloneFullNode,
    JoinExistingDomain,
}

impl TopologyChoice {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "1a" | "company-seed" | "seed" => Some(Self::CompanySeedDa),
            "1b" | "standalone" => Some(Self::StandaloneFullNode),
            "2" | "join" => Some(Self::JoinExistingDomain),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CompanySeedDa => "company-seed",
            Self::StandaloneFullNode => "standalone",
            Self::JoinExistingDomain => "join-existing",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbedDisk {
    pub dev_dir: String,
    pub model: String,
    pub total_bytes: u64,
    pub sector_size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbedNic {
    pub name: String,
    pub mac: String,
    pub link_up: bool,
    pub wireless: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardwareInventory {
    pub arch: String,
    pub cpu_cores: u32,
    pub total_ram_mib: u64,
    pub has_venus_gpu: bool,
    pub has_draw: bool,
    pub has_vmm: bool,
    pub has_audio: bool,
    pub disks: Vec<ProbedDisk>,
    pub nics: Vec<ProbedNic>,
}

impl Default for HardwareInventory {
    fn default() -> Self {
        Self {
            arch: if cfg!(target_arch = "riscv64") {
                "riscv64"
            } else if cfg!(target_arch = "aarch64") {
                "aarch64"
            } else {
                "x86_64"
            }
            .to_owned(),
            cpu_cores: 1,
            total_ram_mib: 4096,
            has_venus_gpu: false,
            has_draw: false,
            has_vmm: false,
            has_audio: false,
            disks: Vec::new(),
            nics: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedPartition {
    pub name: &'static str,
    pub start_byte: u64,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleToggles {
    pub venti: bool,
    pub fossil: bool,
    pub cpu: bool,
    pub gpu: bool,
    pub desktop: bool,
    pub audio_export: bool,
    pub r9sl: bool,
    pub dmz_web: bool,
    pub dmz_enroll: bool,
    pub dmz_edge: bool,
}

impl Default for RoleToggles {
    fn default() -> Self {
        Self {
            venti: false,
            fossil: false,
            cpu: true,
            gpu: false,
            desktop: false,
            audio_export: false,
            r9sl: false,
            dmz_web: false,
            dmz_enroll: false,
            dmz_edge: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SasFingerprint {
    pub hex_code: String,
    pub word_code: String,
}

/// Deterministic 8-hex + 4-word SAS over `(domain, root CA, node keys)`.
///
/// The digest is domain-separated with the literal `r9 mesh sas v1`, matching
/// the `domctl pending` side of the pairing protocol.
pub fn compute_sas_fingerprint(
    domain: &str,
    root_ca_pub: &[u8; 32],
    node_x25519_pub: &[u8; 32],
    node_ed25519_pub: &[u8; 32],
) -> SasFingerprint {
    let domain_hash = {
        let mut hasher = Blake3::new();
        hasher.update(b"r9 mesh domain hash v1");
        hasher.update(domain.as_bytes());
        hasher.finalize()
    };
    let mut hasher = Blake3::new();
    hasher.update(b"r9 mesh sas v1");
    hasher.update(&domain_hash);
    hasher.update(root_ca_pub);
    hasher.update(node_x25519_pub);
    hasher.update(node_ed25519_pub);
    let digest = hasher.finalize();

    SasFingerprint {
        hex_code: format!("{:02x}{:02x}-{:02x}{:02x}", digest[0], digest[1], digest[2], digest[3]),
        word_code: format!(
            "{}-{}-{}-{}",
            SAS_WORDS[(digest[0] & 0x1f) as usize],
            SAS_WORDS[(digest[1] & 0x1f) as usize],
            SAS_WORDS[(digest[2] & 0x1f) as usize],
            SAS_WORDS[(digest[3] & 0x1f) as usize],
        ),
    }
}

/// 8 KiB-aligned partition planner.  `cursor` starts after the boot block.
pub fn plan_disk_partitions(
    disk: &ProbedDisk,
    want_venti: bool,
    want_fossil: bool,
) -> Vec<PlannedPartition> {
    let mut cursor = ALIGN_8K;
    let usable_end = align_down(disk.total_bytes, ALIGN_8K);
    let mut parts = Vec::new();

    let mut alloc = |name: &'static str, requested: u64, cursor: &mut u64| {
        let available = usable_end.saturating_sub(*cursor);
        let size = align_down(requested.min(available), ALIGN_8K);
        if size >= ALIGN_8K {
            parts.push(PlannedPartition { name, start_byte: *cursor, size_bytes: size });
            *cursor += size;
        }
    };

    alloc("9fat", 128 * MIB, &mut cursor);
    alloc("r9nvram", 4 * MIB, &mut cursor);
    if disk.total_bytes >= 8 * GIB {
        alloc("swap", 2 * GIB, &mut cursor);
    }

    let remaining = usable_end.saturating_sub(cursor);
    if remaining < 64 * MIB {
        return parts;
    }

    if want_venti && want_fossil {
        let arenas = align_down((remaining * 65) / 100, ALIGN_8K);
        let isect = align_down(((arenas * 6) / 100).max(64 * MIB), ALIGN_8K);
        alloc("isect0", isect, &mut cursor);
        alloc("arenas0", arenas, &mut cursor);
        let fossil = usable_end.saturating_sub(cursor);
        alloc("fossil", fossil, &mut cursor);
    } else if want_venti {
        alloc("isect0", align_down((remaining * 6) / 100, ALIGN_8K), &mut cursor);
        let arenas = usable_end.saturating_sub(cursor);
        alloc("arenas0", arenas, &mut cursor);
    } else {
        alloc("fossil", remaining, &mut cursor);
    }
    parts
}

const fn align_down(value: u64, align: u64) -> u64 {
    (value / align) * align
}

/// A conservative host probe: absent r9 device files yield a diskless,
/// GPU-less inventory rather than an error.
pub fn probe_system_hardware() -> HardwareInventory {
    let arch = ["/dev/cputype", "#e/cputype", "/env/cputype"]
        .into_iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .map(|text| {
            if text.contains("riscv64") || text.contains("riscv") {
                "riscv64".to_owned()
            } else if text.contains("arm64") || text.contains("aarch64") {
                "aarch64".to_owned()
            } else {
                "x86_64".to_owned()
            }
        })
        .unwrap_or_else(|| HardwareInventory::default().arch);
    let mut inventory = HardwareInventory {
        arch,
        has_venus_gpu: Path::new("/dev/gpu").exists(),
        has_draw: Path::new("/dev/draw").exists(),
        has_vmm: Path::new("/dev/vm").exists(),
        has_audio: Path::new("/dev/audio").exists(),
        ..HardwareInventory::default()
    };
    if let Ok(entries) = fs::read_dir("/dev") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("sd") || name.starts_with("nvme")) {
                continue;
            }
            let dev_dir = format!("/dev/{name}");
            let Ok(ctl) = fs::read_to_string(format!("{dev_dir}/ctl")) else {
                continue;
            };
            let mut model = "VirtIO/NVMe Block Device".to_owned();
            let mut sectors = 0u64;
            let mut sector_size = 512u64;
            for line in ctl.lines() {
                if let Some(inquiry) = line.strip_prefix("inquiry ") {
                    model = inquiry.trim().to_owned();
                } else if let Some(geometry) = line.strip_prefix("geometry ") {
                    let mut fields = geometry.split_whitespace();
                    if let Some(value) = fields.next().and_then(|value| value.parse::<u64>().ok()) {
                        sectors = value;
                    }
                    if let Some(value) = fields.next().and_then(|value| value.parse::<u64>().ok()) {
                        sector_size = value.max(512);
                    }
                }
            }
            if sectors > 0 {
                inventory.disks.push(ProbedDisk {
                    dev_dir,
                    model,
                    total_bytes: sectors.saturating_mul(sector_size),
                    sector_size,
                });
            }
        }
    }
    inventory.nics = probe_net_nics();
    inventory
}

/// The Fossil root named by the kernel bootargs, e.g.
/// `bootargs=fossil!#S/sdF0/fossil` -> `Some("#S/sdF0/fossil")`.  The
/// gen-0000 installer session runs on the card's own Fossil root; a
/// same-card deploy must preserve that card's MBR/FAT/gen-0000 ranges and
/// reuse the existing root rather than planning a fresh disk layout.
fn boot_root_device_from_bootargs(text: &str) -> Option<String> {
    let text = text.trim();
    let rest = text.strip_prefix("fossil!")?;
    let device = rest.split('!').next().unwrap_or(rest).trim();
    (!device.is_empty()).then(|| device.to_owned())
}

fn probe_boot_root_device() -> Option<String> {
    for path in ["#e/bootargs", "/env/bootargs"] {
        let Ok(text) = fs::read_to_string(path) else { continue };
        if let Some(device) = boot_root_device_from_bootargs(&text) {
            return Some(device);
        }
    }
    None
}

/// Probe `/net/etherN` for live interfaces.  The gen-0000 installer namespace
/// binds no #l/#I devices, so bind them first; the Wi-Fi interface is named
/// ether1 and identified by its `media` file, not by a `wl` name.
fn probe_net_nics() -> Vec<ProbedNic> {
    #[cfg(target_os = "r9")]
    let _ =
        crate::network::ensure_live_network_devices(Path::new("/net"), Path::new("/bin/ipconfig"));
    let mut nics = Vec::new();
    for index in 0..8 {
        let name = format!("ether{index}");
        if let Ok(mac) = fs::read_to_string(format!("/net/{name}/addr")) {
            let wireless = fs::read_to_string(format!("/net/{name}/media"))
                .map(|media| media.trim() == "wireless")
                .unwrap_or_else(|_| name.starts_with("wl") || name.contains("wifi"));
            nics.push(ProbedNic { name, mac: mac.trim().to_owned(), link_up: true, wireless });
        }
    }
    nics
}

fn nix_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Emits schema-valid `/cfg/r9/hardware.nix` (or `<stage>/hardware.nix`).
pub fn emit_hardware_nix(
    inventory: &HardwareInventory,
    selected_disk: Option<&ProbedDisk>,
    partitions: &[PlannedPartition],
    ephemeral_diskless: bool,
) -> String {
    let mut out = String::with_capacity(1536);
    out.push_str(&format!(
        "# hardware.nix — synthesized by Plan r9 `inst`\n\
         # arch={} cores={} ramMiB={}\n\
         {{ config, lib, ... }}:\n{{\n",
        inventory.arch, inventory.cpu_cores, inventory.total_ram_mib
    ));
    out.push_str(&format!("  system.arch = \"{}\";\n", inventory.arch));

    if ephemeral_diskless || selected_disk.is_none() {
        out.push_str("  boot.nvram.partition = \"ram-ephemeral\";\n");
    } else if let Some(disk) = selected_disk {
        out.push_str(&format!(
            "  # storage: {} ({})\n",
            disk.dev_dir,
            disk.model.replace('"', "'")
        ));
        for partition in partitions {
            match partition.name {
                "9fat" => out.push_str(&format!(
                    "  boot.loader.partition = \"{}/9fat\";\n",
                    disk.dev_dir
                )),
                "r9nvram" => out.push_str(&format!(
                    "  boot.nvram.partition = \"{}/r9nvram\";\n",
                    disk.dev_dir
                )),
                "swap" => out.push_str(&format!(
                    "  boot.swap.partition = \"{}/swap\";\n",
                    disk.dev_dir
                )),
                _ => {}
            }
        }
        out.push_str(&format!("  boot.disks.devices.\"{}\" = {{\n", disk.dev_dir));
        for partition in partitions {
            out.push_str(&format!(
                "    \"{}\" = {{ startByte = {}; sizeBytes = {}; }};\n",
                partition.name, partition.start_byte, partition.size_bytes
            ));
        }
        out.push_str("  };\n");
    }

    if !inventory.nics.is_empty() {
        out.push_str("  networking.interfaces = {\n");
        for nic in &inventory.nics {
            out.push_str(&format!(
                "    {} = {{ mac = \"{}\"; ipv4 = \"dhcp\"; }};\n",
                nic.name, nic.mac
            ));
        }
        out.push_str("  };\n");
    }
    out.push_str("}\n");
    out
}

/// Hardware emission with the wizard's per-NIC networking state.  Wi-Fi
/// credentials are never emitted; only interface MAC/address configuration.
pub fn emit_hardware_nix_with_network(
    inventory: &HardwareInventory,
    selected_disk: Option<&ProbedDisk>,
    partitions: &[PlannedPartition],
    ephemeral_diskless: bool,
    network: &NetworkState,
) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str(&format!(
        "# hardware.nix — synthesized by Plan r9 `inst`\n\
         # arch={} cores={} ramMiB={}\n\
         {{ config, lib, ... }}:\n{{\n",
        inventory.arch, inventory.cpu_cores, inventory.total_ram_mib
    ));
    out.push_str(&format!("  system.arch = \"{}\";\n", inventory.arch));

    if ephemeral_diskless || selected_disk.is_none() {
        out.push_str("  boot.nvram.partition = \"ram-ephemeral\";\n");
    } else if let Some(disk) = selected_disk {
        out.push_str(&format!(
            "  # storage: {} ({})\n",
            disk.dev_dir,
            disk.model.replace('"', "'")
        ));
        for partition in partitions {
            match partition.name {
                "9fat" => out.push_str(&format!(
                    "  boot.loader.partition = \"{}/9fat\";\n",
                    disk.dev_dir
                )),
                "r9nvram" => out.push_str(&format!(
                    "  boot.nvram.partition = \"{}/r9nvram\";\n",
                    disk.dev_dir
                )),
                "swap" => out.push_str(&format!(
                    "  boot.swap.partition = \"{}/swap\";\n",
                    disk.dev_dir
                )),
                _ => {}
            }
        }
        out.push_str(&format!("  boot.disks.devices.\"{}\" = {{\n", disk.dev_dir));
        for partition in partitions {
            out.push_str(&format!(
                "    \"{}\" = {{ startByte = {}; sizeBytes = {}; }};\n",
                partition.name, partition.start_byte, partition.size_bytes
            ));
        }
        out.push_str("  };\n");
    }

    if !network.nics.is_empty() {
        out.push_str("  networking.interfaces = {\n");
        for nic in &network.nics {
            let ipv4 = match &nic.ipv4 {
                Ipv4Mode::Dhcp => "ipv4 = \"dhcp\";".to_owned(),
                Ipv4Mode::Static { address, gateway, .. } => {
                    let mut fields = format!("address = \"{}\";", nix_escape(address));
                    if let Some(gateway) = gateway {
                        fields.push_str(&format!(" gateway = \"{}\";", nix_escape(gateway)));
                    }
                    format!("ipv4 = {{ {fields} }};")
                }
            };
            out.push_str(&format!(
                "    {} = {{ mac = \"{}\"; {} ipv6LinkLocal = {}; meshRole = \"{}\"; }};\n",
                nic.name,
                nix_escape(&nic.mac),
                ipv4,
                nic.ipv6_link_local,
                nix_escape(&nic.mesh_role)
            ));
        }
        out.push_str("  };\n");
    } else if !inventory.nics.is_empty() {
        out.push_str("  networking.interfaces = {\n");
        for nic in &inventory.nics {
            out.push_str(&format!(
                "    {} = {{ mac = \"{}\"; ipv4 = \"dhcp\"; }};\n",
                nic.name, nic.mac
            ));
        }
        out.push_str("  };\n");
    }
    let mut nameservers: BTreeSet<String> = network.nameservers.iter().cloned().collect();
    for nic in &network.nics {
        if let Ipv4Mode::Static { dns, .. } = &nic.ipv4 {
            nameservers.extend(dns.iter().cloned());
        }
    }
    if !nameservers.is_empty() {
        let list = nameservers.iter().map(|value| format!("\"{}\"", nix_escape(value))).collect::<Vec<_>>().join(" ");
        out.push_str(&format!("  networking.nameservers = [ {list} ];\n"));
    }
    if !network.nics.is_empty() && network.nics.iter().all(|nic| !nic.ipv6_slaac) {
        out.push_str("  networking.ipv6.slaac = false;\n");
    }
    out.push_str("}\n");
    out
}

#[derive(Clone, Debug)]
pub struct WizardCore {
    pub step: WizardStep,
    pub hw: HardwareInventory,
    pub stage_dir: PathBuf,
    pub topology: TopologyChoice,
    pub sysname: String,
    pub domain: String,
    pub unlock_policy: UnlockPolicy,
    pub root_ca_pub_hex: Option<String>,
    pub join_endpoints: Vec<String>,
    pub join_method: EnrollmentMethod,
    pub requested_groups: Vec<String>,
    pub roles: RoleToggles,
    role_snapshot: RoleToggles,
    pub selected_disk_idx: Option<usize>,
    pub ephemeral_diskless: bool,
    pub fossil_root_device: Option<String>,
    /// Fossil root device named by the kernel bootargs (`bootargs=fossil!...`),
    /// when the installer is running from the card's own persistent root.
    /// Same-card deploy keeps the MBR/FAT/gen-0000 extents in place and
    /// reuses the card root instead of repartitioning the boot media.
    pub same_card_root_device: Option<String>,
    pub hardware_nix_buf: String,
    pub config_nix_buf: String,
    pub user_customized_nix: bool,
    pub last_validation: Result<String, String>,
    pub last_error: Option<String>,

    /// True when the installer was entered from `gen-0000` on an existing node.
    pub reentry: bool,
    pub reset_ack_checkbox: bool,
    pub reset_confirm_phrase: String,
    pub reset_authorized: bool,

    pub enabled_contributors: BTreeSet<String>,
    /// Explicit user enable/disable choices for dynamic-default evaluation.
    pub explicit_contributor_choices: BTreeMap<String, bool>,
    pub explicit_system_packages: BTreeSet<String>,
    pub explicit_source_trees: BTreeSet<String>,
    pub toolchain_backend: String,
    pub toolchain_clang: bool,

    pub first_user: FirstUserConfig,
    pub secrets: WizardSecrets,
    pub last_password_error: Option<String>,

    pub join_bundle_path: Option<String>,
    pub join_sas: Option<SasFingerprint>,
    pub join_sas_verified: bool,
    pub join_groups_verified: bool,

    pub network: NetworkState,
    pub desktop: DesktopUiState,
    pub startup_placements: Vec<StartupPlacement>,
    pub package_source: PackageSourceState,
    pub last_dependency_warning: Option<DependencyWarning>,
    pub last_hostname_error: Option<String>,
    pub last_identity_errors: Vec<String>,
}

impl WizardCore {
    pub fn new(hw: HardwareInventory, stage_dir: impl Into<PathBuf>) -> Self {
        let selected = if hw.disks.is_empty() { None } else { Some(0) };
        let probed: Vec<(String, String, bool, bool)> = hw
            .nics
            .iter()
            .map(|nic| (nic.name.clone(), nic.mac.clone(), nic.link_up, nic.wireless))
            .collect();
        let same_card_root_device = probe_boot_root_device();
        let mut core = Self {
            step: WizardStep::Welcome,
            hw,
            stage_dir: stage_dir.into(),
            topology: TopologyChoice::StandaloneFullNode,
            sysname: "desk".to_owned(),
            domain: "glenda.r9".to_owned(),
            unlock_policy: UnlockPolicy::Passphrase,
            root_ca_pub_hex: None,
            join_endpoints: vec!["ff02::9:9!9999".to_owned()],
            join_method: EnrollmentMethod::InteractiveSas,
            requested_groups: vec!["compute".to_owned()],
            roles: RoleToggles::default(),
            role_snapshot: RoleToggles::default(),
            selected_disk_idx: selected,
            ephemeral_diskless: selected.is_none(),
            fossil_root_device: None,
            same_card_root_device,
            hardware_nix_buf: String::new(),
            config_nix_buf: String::new(),
            user_customized_nix: false,
            last_validation: Err("not yet evaluated".to_owned()),
            last_error: None,
            reentry: false,
            reset_ack_checkbox: false,
            reset_confirm_phrase: String::new(),
            reset_authorized: false,
            enabled_contributors: BTreeSet::new(),
            explicit_contributor_choices: BTreeMap::new(),
            explicit_system_packages: BTreeSet::new(),
            explicit_source_trees: BTreeSet::new(),
            toolchain_backend: "cranelift".to_owned(),
            toolchain_clang: false,
            first_user: FirstUserConfig::default(),
            secrets: WizardSecrets::new(),
            last_password_error: None,
            join_bundle_path: None,
            join_sas: None,
            join_sas_verified: false,
            join_groups_verified: false,
            network: NetworkState::from_probed(&probed),
            desktop: DesktopUiState::default(),
            startup_placements: Vec::new(),
            package_source: PackageSourceState::default(),
            last_dependency_warning: None,
            last_hostname_error: None,
            last_identity_errors: Vec::new(),
        };
        core.apply_topology_preset(TopologyChoice::StandaloneFullNode);
        core
    }

    /// Construct a `gen-0000` re-entry core: fresh secrets/defaults, reset
    /// warning active and no old credential reuse.
    pub fn new_reentry(hw: HardwareInventory, stage_dir: impl Into<PathBuf>) -> Self {
        let mut core = Self::new(hw, stage_dir);
        core.mark_reentry();
        core
    }

    /// Enter `gen-0000` destructive re-entry on this core, clearing every
    /// previously entered secret/identity field rather than reusing it.
    pub fn mark_reentry(&mut self) {
        self.reentry = true;
        self.step = WizardStep::Welcome;
        self.secrets.clear_all();
        self.last_password_error = None;
        for nic in &mut self.network.nics {
            if let Some(wifi) = &mut nic.wifi {
                wifi.password = None;
                wifi.ssid.clear();
                wifi.selected = false;
            }
        }
        self.first_user = FirstUserConfig::default();
        self.join_sas = None;
        self.join_sas_verified = false;
        self.join_groups_verified = false;
        self.join_bundle_path = None;
        self.reset_ack_checkbox = false;
        self.reset_confirm_phrase.clear();
        self.reset_authorized = false;
        self.apply_topology_preset(TopologyChoice::StandaloneFullNode);
    }

    pub fn title(&self) -> String {
        format!(
            "Plan r9 installer [{}] step {}/9: {}",
            self.hw.arch,
            WizardStep::ALL.iter().position(|step| *step == self.step).unwrap_or(0) + 1,
            self.step.title()
        )
    }

    pub fn go_next(&mut self) {
        self.step = self.step.next();
    }

    pub fn go_prev(&mut self) {
        self.step = self.step.prev();
    }

    pub fn apply_topology_preset(&mut self, choice: TopologyChoice) {
        self.topology = choice;
        self.enabled_contributors.clear();
        self.explicit_contributor_choices.clear();
        match choice {
            TopologyChoice::CompanySeedDa => {
                self.sysname = "da01".to_owned();
                self.domain = "acme.r9".to_owned();
                self.unlock_policy = UnlockPolicy::DualOperator;
                self.ephemeral_diskless = false;
                self.enable_contributor_internal("mesh-authority", false);
                self.enable_contributor_internal("cpu", false);
            }
            TopologyChoice::StandaloneFullNode => {
                self.sysname = "desk".to_owned();
                self.domain = "glenda.r9".to_owned();
                self.unlock_policy = UnlockPolicy::Passphrase;
                self.ephemeral_diskless = self.selected_disk_idx.is_none();
                self.enable_contributor_internal("mesh-authority", false);
                self.enable_contributor_internal("cpu", false);
                if !self.ephemeral_diskless {
                    self.enable_contributor_internal("venti", false);
                    self.enable_contributor_internal("fossil", false);
                }
                if self.hw.has_venus_gpu {
                    self.enable_contributor_internal("gpu", false);
                }
                if self.hw.has_venus_gpu || self.hw.has_draw {
                    self.enable_contributor_internal("desktop", false);
                }
                if self.hw.has_audio {
                    self.enable_contributor_internal("audio-export", false);
                }
            }
            TopologyChoice::JoinExistingDomain => {
                self.sysname = "node01".to_owned();
                self.domain = "acme.r9".to_owned();
                self.unlock_policy = UnlockPolicy::PlatformSeed;
                self.enable_contributor_internal("mesh-join", false);
                self.enable_contributor_internal("cpu", false);
                if self.hw.has_venus_gpu {
                    self.enable_contributor_internal("gpu", false);
                }
            }
        }
        // Schema default-on contributors (discover, migration, git).
        for id in ["mesh-discover", "cpu-migration", "programs-git"] {
            self.enable_contributor_internal(id, false);
        }
        if choice == TopologyChoice::JoinExistingDomain {
            self.root_ca_pub_hex = None;
        } else if self.root_ca_pub_hex.is_none() {
            self.root_ca_pub_hex = Some("0".repeat(64));
        }
        self.reevaluate_dynamic_defaults();
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
    }

    pub fn active_disk(&self) -> Option<&ProbedDisk> {
        self.selected_disk_idx.and_then(|index| self.hw.disks.get(index))
    }

    pub fn planned_partitions(&self) -> Vec<PlannedPartition> {
        if self.ephemeral_diskless {
            return Vec::new();
        }
        match self.active_disk() {
            Some(disk) => plan_disk_partitions(
                disk,
                self.enabled_contributors.contains("venti"),
                self.enabled_contributors.contains("fossil"),
            ),
            None => Vec::new(),
        }
    }

    pub fn role_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let fossil = self.contributor_enabled("fossil");
        let venti = self.contributor_enabled("venti");
        let r9sl = self.contributor_enabled("r9sl");
        let gpu = self.contributor_enabled("gpu");
        let desktop = self.contributor_enabled("desktop");
        if fossil && !venti {
            warnings.push(
                "services.fossil without local services.venti trusts the mesh venti target"
                    .to_owned(),
            );
        }
        if r9sl && !self.hw.has_vmm {
            warnings.push("services.r9sl needs /dev/vm (#V) on this CPU".to_owned());
        }
        if (gpu || desktop) && !self.hw.has_venus_gpu && !self.hw.has_draw {
            warnings.push("gpu/desktop selected without #G or /dev/draw".to_owned());
        }
        if self.ephemeral_diskless && (venti || fossil) {
            warnings.push("diskless ram-ephemeral mode cannot host venti/fossil".to_owned());
        }
        for row in self.contributor_rows() {
            if row.enabled && !row.supported {
                warnings.push(format!(
                    "{} ({}) is not supported on {} hardware",
                    row.display_name, row.id, self.hw.arch
                ));
            }
        }
        warnings
    }

    // ---- contributor selection / dynamic defaults ----

    pub fn contributor_enabled(&self, id: &str) -> bool {
        self.enabled_contributors.contains(id)
    }

    pub fn enabled_contributor_ids(&self) -> Vec<String> {
        self.enabled_contributors.iter().cloned().collect()
    }

    pub fn enabled_services(&self) -> Vec<String> {
        self.enabled_contributor_ids()
    }

    pub fn explicit_packages(&self) -> Vec<String> {
        self.explicit_system_packages.iter().cloned().collect()
    }

    pub fn explicit_sources(&self) -> Vec<String> {
        self.explicit_source_trees.iter().cloned().collect()
    }

    fn contributor_supported(&self, record: &ContributorRecord) -> bool {
        let arch = normalize_arch(&self.hw.arch);
        if !record.arches.contains(&arch.as_str()) {
            return false;
        }
        for hardware in record.hardware {
            let ok = match *hardware {
                "gpu" => self.hw.has_venus_gpu,
                "gpu-or-draw" => self.hw.has_venus_gpu || self.hw.has_draw,
                "vmm" => self.hw.has_vmm,
                "audio" => self.hw.has_audio,
                "disk" => !self.ephemeral_diskless && self.active_disk().is_some(),
                _ => true,
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn enable_contributor_internal(&mut self, id: &str, mark_explicit: bool) {
        let Some(record) = pkgs::lookup_contributor(id) else { return };
        let id = record.id;
        let requires: Vec<&'static str> = record.requires.to_vec();
        for required in requires {
            if !self.enabled_contributors.contains(required) {
                self.enable_contributor_internal(required, false);
            }
        }
        if record.kind == pkgs::ContributorKind::AutoStart
            && !self.enabled_contributors.contains("desktop")
        {
            self.enable_contributor_internal("desktop", false);
        }
        self.enabled_contributors.insert(id.to_owned());
        if mark_explicit {
            self.explicit_contributor_choices.insert(id.to_owned(), true);
        }
    }

    fn remove_placements_for_contributor(&mut self, id: &str) -> Vec<String> {
        let Some(record) = pkgs::lookup_contributor(id) else { return Vec::new() };
        if record.kind != pkgs::ContributorKind::AutoStart {
            return Vec::new();
        }
        let app = catalog::lookup_auto_start_app(id);
        let command = app.map(|app| app.command);
        let mut removed = Vec::new();
        self.startup_placements.retain(|placement| {
            let matches_id = placement.app_id.as_deref() == Some(id);
            let matches_command = command.is_some_and(|command| placement.command == command);
            if matches_id || matches_command {
                removed.push(placement.label.clone().unwrap_or_else(|| placement.command.clone()));
                false
            } else {
                true
            }
        });
        removed
    }

    /// Recompute dynamic defaults (`Follows` rules + explicit restoration +
    /// requirement pruning) without changing explicit package/source sets.
    pub fn reevaluate_dynamic_defaults(&mut self) {
        for _ in 0..(pkgs::CONTRIBUTORS.len() * 2 + 4) {
            let snapshot = self.enabled_contributors.clone();
            let desktop_enabled = self.enabled_contributors.contains("desktop");
            let ttf = self.desktop.settings.shell.font.source == FontSource::Ttf;
            if ttf && desktop_enabled {
                self.enabled_contributors.insert("desktop-font-ttf".to_owned());
            } else {
                self.enabled_contributors.remove("desktop-font-ttf");
            }
            let wallpaper = self
                .desktop
                .settings
                .background
                .image
                .as_deref()
                .is_some_and(|path| path.starts_with("/lib/wallpaper/"));
            if wallpaper && desktop_enabled {
                self.enabled_contributors.insert("desktop-wallpaper".to_owned());
            } else {
                self.enabled_contributors.remove("desktop-wallpaper");
            }
            for record in pkgs::CONTRIBUTORS {
                if self.explicit_contributor_choices.contains_key(record.id) {
                    continue;
                }
                match record.default {
                    pkgs::DefaultBehavior::DefaultOn => {
                        self.enabled_contributors.insert(record.id.to_owned());
                    }
                    pkgs::DefaultBehavior::Follows(parent) => {
                        if self.enabled_contributors.contains(parent)
                            && self.contributor_supported(record)
                        {
                            self.enabled_contributors.insert(record.id.to_owned());
                        } else {
                            self.enabled_contributors.remove(record.id);
                        }
                    }
                    _ => {}
                }
            }
            // Restore explicit choices whose requirements are satisfied again.
            let explicit: Vec<(String, bool)> = self
                .explicit_contributor_choices
                .iter()
                .map(|(id, on)| (id.clone(), *on))
                .collect();
            for (id, on) in explicit {
                if !on || self.enabled_contributors.contains(&id) {
                    continue;
                }
                let Some(record) = pkgs::lookup_contributor(&id) else { continue };
                if record.requires.iter().all(|req| self.enabled_contributors.contains(*req)) {
                    if record.kind == pkgs::ContributorKind::AutoStart
                        && !self.enabled_contributors.contains("desktop")
                    {
                        continue;
                    }
                    self.enabled_contributors.insert(id);
                }
            }
            // Prune enabled contributors whose contributor prerequisites vanished.
            let mut prune = Vec::new();
            for id in &self.enabled_contributors {
                if let Some(record) = pkgs::lookup_contributor(id)
                    && record
                        .requires
                        .iter()
                        .any(|required| !self.enabled_contributors.contains(*required))
                {
                    prune.push(id.clone());
                }
            }
            for id in prune {
                self.enabled_contributors.remove(&id);
                self.remove_placements_for_contributor(&id);
            }
            if self.enabled_contributors == snapshot {
                break;
            }
        }
    }

    pub fn set_contributor_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        let Some(record) = pkgs::lookup_contributor(id) else {
            return Err(format!("unknown contributor '{id}'"));
        };
        let id = record.id;
        let arch = normalize_arch(&self.hw.arch);
        if enabled && !record.arches.contains(&arch.as_str()) {
            return Err(format!(
                "contributor '{id}' is not supported on architecture '{}'",
                self.hw.arch
            ));
        }
        if enabled {
            for conflict in record.conflicts {
                if self.enabled_contributors.contains(*conflict) {
                    return Err(format!(
                        "contributor '{id}' conflicts with enabled contributor '{conflict}'"
                    ));
                }
            }
            self.enable_contributor_internal(id, true);
        } else {
            self.explicit_contributor_choices.insert(id.to_owned(), false);
            self.enabled_contributors.remove(id);
            self.remove_placements_for_contributor(id);
        }
        self.reevaluate_dynamic_defaults();
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn select_service(&mut self, id: &str) -> Result<(), String> {
        self.set_contributor_enabled(id, true)
    }

    pub fn deselect_service(&mut self, id: &str) -> Result<(), String> {
        self.set_contributor_enabled(id, false)
    }

    pub fn contributor_rows(&self) -> Vec<catalog::ContributorRow> {
        pkgs::CONTRIBUTORS
            .iter()
            .map(|record| catalog::ContributorRow {
                id: record.id.to_owned(),
                nix_option: record.nix_option.to_owned(),
                display_name: record.display_name.to_owned(),
                description: record.description.to_owned(),
                kind: record.kind,
                enabled: self.enabled_contributors.contains(record.id),
                supported: self.contributor_supported(record),
                required_packages: record.required_packages.iter().map(|s| (*s).to_owned()).collect(),
                required_source_trees: record
                    .required_source_trees
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                hardware: record.hardware.iter().map(|s| (*s).to_owned()).collect(),
                arches: record.arches.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect()
    }

    pub fn selected_contributors_requiring_package(
        &self,
        package: &str,
    ) -> Vec<&'static ContributorRecord> {
        pkgs::contributors_requiring_package(package)
            .into_iter()
            .filter(|record| self.enabled_contributors.contains(record.id))
            .collect()
    }

    pub fn selected_contributors_requiring_source_tree(
        &self,
        tree: &str,
    ) -> Vec<&'static ContributorRecord> {
        pkgs::contributors_requiring_source_tree(tree)
            .into_iter()
            .filter(|record| self.enabled_contributors.contains(record.id))
            .collect()
    }

    // ---- explicit vs inherited closure ----

    pub fn inherited_packages(&self) -> BTreeSet<String> {
        let ids: Vec<&str> = self.enabled_contributors.iter().map(String::as_str).collect();
        let mut packages: BTreeSet<String> =
            pkgs::contributor_closure(&ids).packages.into_iter().collect();
        if self.enabled_contributors.contains("programs-toolchain") {
            packages.extend(pkgs::toolchain_system_packages(
                true,
                &self.toolchain_backend,
                self.toolchain_clang,
            ));
        }
        packages
    }

    pub fn effective_system_packages(&self) -> BTreeSet<String> {
        let mut packages = self.explicit_system_packages.clone();
        packages.extend(self.inherited_packages());
        packages
    }

    pub fn inherited_source_trees(&self) -> BTreeSet<String> {
        let ids: Vec<&str> = self.enabled_contributors.iter().map(String::as_str).collect();
        pkgs::contributor_closure(&ids).source_trees.into_iter().collect()
    }

    pub fn effective_source_trees(&self) -> BTreeSet<String> {
        let mut trees = self.explicit_source_trees.clone();
        trees.extend(self.inherited_source_trees());
        trees
    }

    pub fn effective_initrd_packages(&self) -> Vec<String> {
        let mut packages: BTreeSet<String> = pkgs::initrd_profile_packages("local")
            .unwrap_or_default()
            .into_iter()
            .collect();
        let ids: Vec<&str> = self.enabled_contributors.iter().map(String::as_str).collect();
        packages.extend(pkgs::contributor_closure(&ids).initrd_packages);
        if self.contributor_enabled("fossil") {
            packages.insert("fossilsrv".to_owned());
        }
        packages.into_iter().collect()
    }

    pub fn package_rows(&self) -> Vec<PackageRow> {
        let explicit = &self.explicit_system_packages;
        let inherited = self.inherited_packages();
        let effective = self.effective_system_packages();
        let arch = normalize_arch(&self.hw.arch);
        pkgs::CATALOG
            .iter()
            .filter(|record| !record.allowed_layers.contains(&"source"))
            .map(|record| {
                let required_by: Vec<String> = pkgs::contributors_requiring_package(record.name)
                    .into_iter()
                    .filter(|contributor| self.enabled_contributors.contains(contributor.id))
                    .map(|contributor| contributor.id.to_owned())
                    .collect();
                let catalog_required_by = pkgs::contributors_requiring_package(record.name)
                    .into_iter()
                    .map(|contributor| contributor.id.to_owned())
                    .collect();
                let layer = if record.allowed_layers.contains(&"system") {
                    "system"
                } else if record.allowed_layers.contains(&"initrd") {
                    "initrd"
                } else {
                    "other"
                };
                PackageRow {
                    name: record.name.to_owned(),
                    layer,
                    selected: effective.contains(record.name),
                    explicit: explicit.contains(record.name),
                    inherited: inherited.contains(record.name),
                    required_by,
                    catalog_required_by,
                    available_on_arch: matches!(arch.as_str(), "x86_64" | "aarch64" | "riscv64"),
                }
            })
            .collect()
    }

    pub fn source_rows(&self) -> Vec<SourceRow> {
        let explicit = &self.explicit_source_trees;
        let inherited = self.inherited_source_trees();
        let effective = self.effective_source_trees();
        pkgs::CATALOG
            .iter()
            .filter(|record| record.allowed_layers.contains(&"source"))
            .map(|record| SourceRow {
                name: record.name.to_owned(),
                selected: effective.contains(record.name),
                explicit: explicit.contains(record.name),
                inherited: inherited.contains(record.name),
                required_by: pkgs::contributors_requiring_source_tree(record.name)
                    .into_iter()
                    .filter(|contributor| self.enabled_contributors.contains(contributor.id))
                    .map(|contributor| contributor.id.to_owned())
                    .collect(),
                catalog_required_by: pkgs::contributors_requiring_source_tree(record.name)
                    .into_iter()
                    .map(|contributor| contributor.id.to_owned())
                    .collect(),
            })
            .collect()
    }

    pub fn select_package(&mut self, name: &str) -> Result<(), String> {
        let Some(record) = pkgs::lookup(name) else {
            return Err(format!("unknown package '{name}'"));
        };
        if record.allowed_layers.contains(&"source") {
            return Err(format!("'{name}' is a source tree; use select_source_tree"));
        }
        self.explicit_system_packages.insert(name.to_owned());
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn deselect_package(
        &mut self,
        package: &str,
    ) -> Result<DeselectionOutcome, DependencyWarning> {
        let warning = self.package_dependency_warning(package);
        if let Some(warning) = warning {
            self.last_dependency_warning = Some(warning.clone());
            return Err(warning);
        }
        let removed = self.explicit_system_packages.remove(package);
        self.last_dependency_warning = None;
        if removed {
            self.regenerate_or_patch_nix();
        }
        Ok(DeselectionOutcome {
            package: package.to_owned(),
            ..DeselectionOutcome::default()
        })
    }

    pub fn package_dependency_warning(&self, package: &str) -> Option<DependencyWarning> {
        let mut services = BTreeSet::new();
        let mut apps = BTreeSet::new();
        for contributor in pkgs::contributors_requiring_package(package) {
            if !self.enabled_contributors.contains(contributor.id) {
                continue;
            }
            if contributor.kind == pkgs::ContributorKind::AutoStart {
                apps.insert(contributor.id.to_owned());
            } else {
                services.insert(contributor.id.to_owned());
            }
        }
        if services.is_empty() && apps.is_empty() {
            return None;
        }
        let affected_services: Vec<String> = services.into_iter().collect();
        let affected_auto_start: Vec<String> = apps.into_iter().collect();
        Some(DependencyWarning {
            package: package.to_owned(),
            message: catalog::dependency_warning_message(
                package,
                &affected_services,
                &affected_auto_start,
            ),
            affected_services,
            affected_auto_start,
        })
    }

    /// Confirm a previously warned dependent-program deselection: remove the
    /// explicit package and cascade-disable every service/auto-start entry
    /// that requires it.
    pub fn confirm_package_deselection(&mut self, package: &str) -> Result<DeselectionOutcome, String> {
        let warning = self.package_dependency_warning(package);
        self.explicit_system_packages.remove(package);
        let mut outcome = DeselectionOutcome { package: package.to_owned(), ..Default::default() };
        if let Some(warning) = warning {
            for service in &warning.affected_services {
                self.enabled_contributors.remove(service);
                self.explicit_contributor_choices.insert(service.clone(), false);
                outcome.deselected_services.push(service.clone());
            }
            for app in &warning.affected_auto_start {
                self.enabled_contributors.remove(app);
                self.explicit_contributor_choices.insert(app.clone(), false);
                outcome.removed_auto_start.push(app.clone());
                let removed = self.remove_placements_for_contributor(app);
                outcome.removed_placements.extend(removed);
            }
            self.reevaluate_dynamic_defaults();
        }
        self.last_dependency_warning = None;
        self.regenerate_or_patch_nix();
        Ok(outcome)
    }

    pub fn request_package_deselection(
        &mut self,
        package: &str,
    ) -> Result<DeselectionOutcome, DependencyWarning> {
        self.deselect_package(package)
    }

    pub fn cancel_pending_deselection(&mut self) {
        self.last_dependency_warning = None;
    }

    pub fn select_source_tree(&mut self, name: &str) -> Result<(), String> {
        if !pkgs::has_package(name) || !pkgs::allowed_in_layer(name, "source") {
            return Err(format!("unknown source tree '{name}'"));
        }
        self.explicit_source_trees.insert(name.to_owned());
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn deselect_source_tree(
        &mut self,
        tree: &str,
    ) -> Result<DeselectionOutcome, DependencyWarning> {
        let mut services = Vec::new();
        let mut apps = Vec::new();
        for contributor in pkgs::contributors_requiring_source_tree(tree) {
            if !self.enabled_contributors.contains(contributor.id) {
                continue;
            }
            if contributor.kind == pkgs::ContributorKind::AutoStart {
                apps.push(contributor.id.to_owned());
            } else {
                services.push(contributor.id.to_owned());
            }
        }
        services.sort();
        apps.sort();
        if !services.is_empty() || !apps.is_empty() {
            let warning = DependencyWarning {
                package: tree.to_owned(),
                affected_services: services.clone(),
                affected_auto_start: apps.clone(),
                message: format!(
                    "Deselecting this source tree also deselects services {}. Continue?",
                    catalog::join_names(&services)
                ),
            };
            self.last_dependency_warning = Some(warning.clone());
            return Err(warning);
        }
        self.explicit_source_trees.remove(tree);
        self.last_dependency_warning = None;
        self.regenerate_or_patch_nix();
        Ok(DeselectionOutcome { package: tree.to_owned(), ..Default::default() })
    }

    pub fn confirm_source_tree_deselection(
        &mut self,
        tree: &str,
    ) -> Result<DeselectionOutcome, String> {
        let mut services = Vec::new();
        let mut apps = Vec::new();
        for contributor in pkgs::contributors_requiring_source_tree(tree) {
            if !self.enabled_contributors.contains(contributor.id) {
                continue;
            }
            if contributor.kind == pkgs::ContributorKind::AutoStart {
                apps.push(contributor.id.to_owned());
            } else {
                services.push(contributor.id.to_owned());
            }
        }
        services.sort();
        apps.sort();
        self.explicit_source_trees.remove(tree);
        for service in &services {
            self.enabled_contributors.remove(service);
            self.explicit_contributor_choices.insert(service.clone(), false);
        }
        let mut outcome = DeselectionOutcome { package: tree.to_owned(), ..Default::default() };
        outcome.deselected_services = services;
        for app in &apps {
            self.enabled_contributors.remove(app);
            self.explicit_contributor_choices.insert(app.clone(), false);
            outcome.removed_auto_start.push(app.clone());
            let removed = self.remove_placements_for_contributor(app);
            outcome.removed_placements.extend(removed);
        }
        self.reevaluate_dynamic_defaults();
        self.last_dependency_warning = None;
        self.regenerate_or_patch_nix();
        Ok(outcome)
    }

    // ---- identity / topology ----

    pub fn validate_hostname(name: &str) -> Result<(), String> {
        if name.is_empty()
            || name.len() > 63
            || !name.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(format!(
                "hostname '{name}' must be 1..=63 chars of [a-z0-9-]"
            ));
        }
        Ok(())
    }

    pub fn validate_domain(domain: &str) -> Result<(), String> {
        if domain.is_empty()
            || domain.len() > 253
            || domain.bytes().any(|byte| byte < 0x21 || byte == 0x7f)
        {
            return Err(format!("domain '{domain}' must be 1..=253 non-whitespace characters"));
        }
        Ok(())
    }

    pub fn hostname_error(&self) -> Option<String> {
        Self::validate_hostname(&self.sysname).err()
    }

    pub fn identity_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if let Err(error) = Self::validate_hostname(&self.sysname) {
            errors.push(error);
        }
        if let Err(error) = Self::validate_domain(&self.domain) {
            errors.push(error);
        }
        if self.topology == TopologyChoice::JoinExistingDomain {
            if self.join_endpoints.iter().all(|endpoint| endpoint.trim().is_empty()) {
                errors.push("join topology requires an authority endpoint or discovered domain".to_owned());
            }
            if self.join_method == EnrollmentMethod::OfflineBundle
                && self.join_bundle_path.as_deref().is_none_or(|path| path.trim().is_empty())
            {
                errors.push("offline bundle join requires a bundle selection".to_owned());
            }
            if !self.join_sas_verified {
                errors.push("join SAS has not been verified".to_owned());
            }
            if !self.join_groups_verified {
                errors.push("join granted groups have not been verified".to_owned());
            }
        }
        if let Some(error) = self.last_password_error.clone() {
            if !self.secrets.user_password().is_some_and(|secret| !secret.is_empty()) {
                errors.push(error);
            }
        }
        errors
    }

    pub fn set_hostname(&mut self, name: &str) -> Result<(), String> {
        let result = Self::validate_hostname(name);
        self.last_hostname_error = result.clone().err();
        self.sysname = name.to_owned();
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        result
    }

    pub fn set_domain(&mut self, domain: &str) -> Result<(), String> {
        let result = Self::validate_domain(domain);
        self.domain = domain.to_owned();
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        result
    }

    pub fn generates_ca(&self) -> bool {
        self.topology != TopologyChoice::JoinExistingDomain
            && self.contributor_enabled("mesh-authority")
    }

    pub fn set_join_endpoint(&mut self, endpoint: impl Into<String>) {
        self.join_endpoints = vec![endpoint.into()];
        self.join_sas_verified = false;
    }

    pub fn set_join_method(&mut self, method: EnrollmentMethod) {
        self.join_method = method;
        self.join_sas_verified = false;
    }

    pub fn select_join_bundle(&mut self, path: impl Into<String>) {
        self.join_bundle_path = Some(path.into());
        self.join_method = EnrollmentMethod::OfflineBundle;
    }

    pub fn set_join_authority_material(
        &mut self,
        domain: &str,
        root_ca_pub_hex: &str,
        endpoint: Option<&str>,
    ) -> Result<(), String> {
        Self::validate_domain(domain)?;
        if root_ca_pub_hex.len() != 64
            || !root_ca_pub_hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("join root CA public key must be 64 hex characters".to_owned());
        }
        self.domain = domain.to_owned();
        self.root_ca_pub_hex = Some(root_ca_pub_hex.to_ascii_lowercase());
        if let Some(endpoint) = endpoint {
            self.join_endpoints = vec![endpoint.to_owned()];
        }
        self.join_sas_verified = false;
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_join_sas(&mut self, sas: SasFingerprint) {
        self.join_sas = Some(sas);
        self.join_sas_verified = false;
    }

    pub fn confirm_join_sas(&mut self, typed: &str) -> bool {
        let Some(sas) = &self.join_sas else { return false };
        let normalized = typed.trim().to_ascii_uppercase();
        let ok = !normalized.is_empty()
            && (normalized == sas.hex_code.to_ascii_uppercase()
                || normalized == sas.word_code.to_ascii_uppercase());
        self.join_sas_verified = ok;
        ok
    }

    pub fn confirm_join_groups(&mut self, groups: Vec<String>) -> Result<(), String> {
        if groups.is_empty() {
            return Err("at least one granted group is required for join".to_owned());
        }
        if groups.iter().any(|group| group.trim().is_empty()) {
            return Err("granted group names must be non-empty".to_owned());
        }
        self.requested_groups = groups;
        self.join_groups_verified = true;
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    // ---- first user / secrets ----

    pub fn validate_username(name: &str) -> Result<(), String> {
        let mut bytes = name.bytes();
        let Some(first) = bytes.next() else {
            return Err("username must not be empty".to_owned());
        };
        if name.len() > 31
            || !(first.is_ascii_lowercase() || first == b'_')
            || !bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-')
        {
            return Err(format!(
                "username '{name}' must match [a-z_][a-z0-9_-]{{0,30}}"
            ));
        }
        Ok(())
    }

    pub fn validate_uid(uid: &str) -> Result<(), String> {
        let canonical = !uid.is_empty()
            && uid.len() <= 20
            && !(uid.len() > 1 && uid.starts_with('0'))
            && uid.bytes().all(|byte| byte.is_ascii_digit())
            && uid != "0"
            && uid.parse::<u64>().is_ok();
        if !canonical {
            return Err(format!(
                "uid '{uid}' must be a canonical unsigned decimal string in 1..=18446744073709551615"
            ));
        }
        Ok(())
    }

    pub fn set_first_user_username(&mut self, username: &str) -> Result<(), String> {
        Self::validate_username(username)?;
        self.first_user.username = username.to_owned();
        self.first_user.sync_home();
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_first_user_uid(&mut self, uid: &str) -> Result<(), String> {
        Self::validate_uid(uid)?;
        self.first_user.uid = uid.to_owned();
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_first_user_password(
        &mut self,
        password: &str,
        confirmation: &str,
    ) -> Result<(), String> {
        if password.is_empty() {
            return Err("password must not be empty".to_owned());
        }
        if password.len() > 256 {
            return Err("password must be at most 256 bytes".to_owned());
        }
        if password != confirmation {
            let error = "password confirmation does not match".to_owned();
            self.last_password_error = Some(error.clone());
            self.secrets.clear_user_password();
            return Err(error);
        }
        self.secrets.set_user_password(password);
        self.last_password_error = None;
        Ok(())
    }

    pub fn change_first_user_password(
        &mut self,
        password: &str,
        confirmation: &str,
    ) -> Result<(), String> {
        self.secrets.clear_user_password();
        self.set_first_user_password(password, confirmation)
    }

    pub fn set_password(&mut self, password: &str, confirmation: &str) -> Result<(), String> {
        self.set_first_user_password(password, confirmation)
    }

    pub fn password_set(&self) -> bool {
        self.user_password_set()
    }

    pub fn user_password_set(&self) -> bool {
        self.secrets.user_password().is_some_and(|secret| !secret.is_empty())
    }

    // ---- desktop settings ----

    pub fn validate_desktop_settings(&self) -> Result<(), String> {
        r9_desktop_config::validate(&self.desktop.settings.to_raw())
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn update_desktop_settings(
        &mut self,
        update: impl FnOnce(&mut RawDesktopSettings),
    ) -> Result<(), String> {
        let mut raw = self.desktop.settings.to_raw();
        update(&mut raw);
        let settings = r9_desktop_config::validate(&raw)
            .map_err(|error| error.to_string())?;
        self.desktop.settings = settings;
        self.reevaluate_dynamic_defaults();
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_desktop_theme_preset(&mut self, preset: &str) -> Result<(), String> {
        self.update_desktop_settings(|raw| raw.theme_preset = preset.to_owned())
    }

    pub fn set_desktop_accent_color(&mut self, role: ColorRole, color: &str) -> Result<(), String> {
        self.update_desktop_settings(|raw| {
            raw.theme_colors.insert(role, color.to_owned());
        })
    }

    pub fn set_desktop_font(
        &mut self,
        source: FontSource,
        path: Option<String>,
        size: i64,
        weight: &str,
        antialias: bool,
        scale: i64,
        fallback_paths: Vec<String>,
    ) -> Result<(), String> {
        self.update_desktop_settings(|raw| {
            raw.font_source = source.as_str().to_owned();
            raw.font_path = path;
            raw.font_size = size;
            raw.font_weight = weight.to_owned();
            raw.font_antialias = antialias;
            raw.font_scale = scale;
            raw.font_fallback_paths = fallback_paths;
        })?;
        self.reevaluate_dynamic_defaults();
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_desktop_wallpaper(
        &mut self,
        image: Option<String>,
        fit: &str,
    ) -> Result<(), String> {
        self.update_desktop_settings(|raw| {
            raw.background_image = image;
            raw.background_fit = fit.to_owned();
        })
    }

    pub fn set_desktop_drop_shadow(
        &mut self,
        enable: bool,
        radius: i64,
        opacity: i64,
        offset_x: i64,
        offset_y: i64,
    ) -> Result<(), String> {
        self.update_desktop_settings(|raw| {
            raw.shadow_enable = enable;
            raw.shadow_radius = radius;
            raw.shadow_opacity = opacity;
            raw.shadow_offset_x = offset_x;
            raw.shadow_offset_y = offset_y;
        })
    }

    pub fn set_desktop_window_opacity(
        &mut self,
        focused: i64,
        unfocused: i64,
    ) -> Result<(), String> {
        self.update_desktop_settings(|raw| {
            raw.opacity_focused = focused;
            raw.opacity_unfocused = unfocused;
        })
    }

    pub fn set_desktop_scroll(
        &mut self,
        lines_per_step: usize,
        invert: bool,
        follows_pointer: bool,
        wheel_enable: bool,
    ) -> Result<(), String> {
        self.update_desktop_settings(|raw| {
            raw.scroll_lines_per_step = r9_desktop_config::RawScrollStep::Int(lines_per_step as i64);
            raw.scroll_invert = invert;
            raw.scroll_follows_pointer = follows_pointer;
            raw.scroll_wheel_enable = wheel_enable;
        })
    }

    pub fn set_desktop_mouse_bindings(&mut self, bindings: Vec<String>) -> Result<(), String> {
        self.update_desktop_settings(|raw| raw.mouse_bindings = bindings)
    }

    pub fn set_desktop_bar(&mut self, bar: DesktopBarSpec) -> Result<(), String> {
        let enable = bar.enable;
        self.desktop.bar = bar;
        self.desktop.bar.enable = false;
        self.set_contributor_enabled("desktop-bar", enable)?;
        Ok(())
    }

    pub fn set_virtual_desktops(&mut self, vdbar_enable: bool, local_workspaces: u32) -> Result<(), String> {
        if !(1..=16).contains(&local_workspaces) {
            return Err(format!("local workspaces {local_workspaces} must be in 1..=16"));
        }
        self.desktop.vdbar_enable = vdbar_enable;
        self.desktop.local_workspaces = local_workspaces;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn desktop_changes(&self) -> Vec<DesktopChange> {
        let spec = self.build_draft_spec();
        let current = desktop_leaves(&spec.services.desktop);
        let default_spec = default_desktop_role();
        let default = desktop_leaves(&default_spec);
        let mut changes = Vec::new();
        for (path, value) in current {
            let default_value = default.get(&path).cloned().unwrap_or_else(|| "null".to_owned());
            if value != default_value {
                changes.push(DesktopChange {
                    option_path: format!("services.desktop.{path}"),
                    value,
                    default_value,
                });
            }
        }
        changes
    }

    // ---- auto-start and layout ----

    pub fn select_auto_start_app(&mut self, app_id: &str) -> Result<(), String> {
        let app = catalog::lookup_auto_start_app(app_id)
            .ok_or_else(|| format!("unknown auto-start app '{app_id}'"))?;
        let contributor_id = app.id;
        let Some(record) = pkgs::lookup_contributor(contributor_id) else {
            return Err(format!("auto-start app '{}' has no catalog contributor", app.display_name));
        };
        if !self.contributor_supported(record) {
            return Err(format!("auto-start app '{}' is not supported on this hardware", app.display_name));
        }
        self.enable_contributor_internal(contributor_id, true);
        self.reevaluate_dynamic_defaults();
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn deselect_auto_start_app(&mut self, app_id: &str) -> Result<(), String> {
        let app = catalog::lookup_auto_start_app(app_id)
            .ok_or_else(|| format!("unknown auto-start app '{app_id}'"))?;
        self.explicit_contributor_choices.insert(app.id.to_owned(), false);
        self.enabled_contributors.remove(app.id);
        let removed = self.remove_placements_for_contributor(app.id);
        self.last_dependency_warning = None;
        let _ = removed;
        self.reevaluate_dynamic_defaults();
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn auto_start_apps_selected(&self) -> Vec<&'static pkgs::AutoStartAppRecord> {
        catalog::selected_auto_start_contributors(
            &self.enabled_contributors.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }

    pub fn auto_start_enabled(&self, app_id: &str) -> bool {
        catalog::lookup_auto_start_app(app_id)
            .is_some_and(|app| self.enabled_contributors.contains(app.id))
    }

    /// Effective placements for every selected auto-start app: explicit
    /// placements keep user geometry; unpositioned apps get deterministic
    /// grid defaults.
    pub fn placements(&self) -> Vec<StartupPlacement> {
        let apps = self.auto_start_apps_selected();
        let mut result = Vec::new();
        for (index, app) in apps.iter().enumerate() {
            let existing = self.startup_placements.iter().find(|placement| {
                placement.app_id.as_deref() == Some(app.id)
                    || (placement.app_id.is_none() && placement.command == app.command)
            });
            let mut placement = existing.cloned().unwrap_or_else(|| {
                default_placement_for_app(app, index, apps.len())
            });
            placement.app_id = Some(app.id.to_owned());
            if placement.label.is_none() {
                placement.label = Some(app.display_name.to_owned());
            }
            result.push(placement);
        }
        result.sort_by(|left, right| {
            left.z_order
                .cmp(&right.z_order)
                .then_with(|| left.workspace.cmp(&right.workspace))
                .then_with(|| left.command.cmp(&right.command))
        });
        result
    }

    pub fn placement_for_app(&self, app_id: &str) -> Option<StartupPlacement> {
        self.placements().into_iter().find(|placement| placement.app_id.as_deref() == Some(app_id))
    }

    pub fn set_startup_placements(
        &mut self,
        placements: Vec<StartupPlacement>,
    ) -> Result<(), String> {
        for placement in &placements {
            placement.validate()?;
        }
        self.startup_placements = placements;
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn update_placement(&mut self, placement: StartupPlacement) -> Result<(), String> {
        placement.validate()?;
        if let Some(existing) = self.startup_placements.iter_mut().find(|existing| {
            (placement.app_id.is_some() && existing.app_id == placement.app_id)
                || existing.command == placement.command
        }) {
            *existing = placement;
        } else {
            self.startup_placements.push(placement);
        }
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn startup_windows(&self) -> Vec<StartupWindow> {
        self.placements()
            .iter()
            .filter_map(|placement| placement.to_startup_window().ok())
            .collect()
    }

    // ---- networking ----

    pub fn refresh_nics_from_hardware(&mut self) {
        // Wi-Fi firmware upload runs in a background kproc; re-probe when the
        // network page opens so ether1 appears once the radio has published.
        #[cfg(target_os = "r9")]
        {
            for probed in probe_net_nics() {
                if let Some(existing) = self.hw.nics.iter_mut().find(|nic| nic.name == probed.name)
                {
                    *existing = probed;
                } else {
                    self.hw.nics.push(probed);
                }
            }
        }
        for probed in &self.hw.nics {
            if let Some(nic) = self.network.nic_mut(&probed.name) {
                if probed.wireless && nic.kind != NicLinkKind::Wireless {
                    nic.kind = NicLinkKind::Wireless;
                    nic.wifi.get_or_insert_with(Default::default);
                }
                nic.link_up = probed.link_up;
                if !probed.mac.is_empty() {
                    nic.mac = probed.mac.clone();
                }
            } else {
                let nic = if probed.wireless {
                    NicConfig::new_wireless(probed.name.clone(), probed.mac.clone(), probed.link_up)
                } else {
                    NicConfig::new_wired(probed.name.clone(), probed.mac.clone(), probed.link_up)
                };
                self.network.nics.push(nic);
            }
        }
        self.network.rebuild_route_precedence();
    }

    pub fn enumerate_nics(&self) -> &[NicConfig] {
        &self.network.nics
    }

    pub fn set_nic_ipv4(&mut self, interface: &str, ipv4: Ipv4Mode) -> Result<(), String> {
        let nic = self
            .network
            .nic_mut(interface)
            .ok_or_else(|| format!("unknown network interface '{interface}'"))?;
        nic.ipv4 = ipv4;
        self.network.validate().map_err(|errors| errors.join("\n"))?;
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_nic_ipv6(
        &mut self,
        interface: &str,
        slaac: bool,
        ra: bool,
        link_local: bool,
    ) -> Result<(), String> {
        let nic = self
            .network
            .nic_mut(interface)
            .ok_or_else(|| format!("unknown network interface '{interface}'"))?;
        nic.ipv6_slaac = slaac;
        nic.ipv6_ra = ra;
        nic.ipv6_link_local = link_local;
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_wifi_credentials(
        &mut self,
        interface: &str,
        ssid: &str,
        security: WifiSecurity,
        password: Option<&str>,
    ) -> Result<(), String> {
        let Some(nic) = self.network.nic_mut(interface) else {
            return Err(format!("unknown network interface '{interface}'"));
        };
        if nic.kind != NicLinkKind::Wireless {
            return Err(format!("interface '{interface}' is not wireless"));
        }
        let mut wifi = nic.wifi.clone().unwrap_or_default();
        wifi.ssid = ssid.to_owned();
        wifi.security = security;
        wifi.selected = true;
        if security.requires_password() {
            let Some(password) = password else {
                return Err(format!("Wi-Fi security '{}' requires a password", security.as_str()));
            };
            if password.is_empty() {
                return Err("Wi-Fi password must not be empty".to_owned());
            }
            wifi.password = Some(SecretString::new(password));
            self.secrets.set_wifi_password(interface, password);
        } else {
            if password.is_some_and(|value| !value.is_empty()) {
                return Err("open Wi-Fi must not carry a password".to_owned());
            }
            wifi.password = None;
            self.secrets.clear_wifi_password(interface);
        }
        nic.wifi = Some(wifi);
        self.network.validate().map_err(|errors| errors.join("\n"))?;
        self.secret_safety_check()?;
        Ok(())
    }

    pub fn set_wifi_scan_results(
        &mut self,
        interface: &str,
        entries: Vec<WifiScanEntry>,
    ) -> Result<(), String> {
        let Some(nic) = self.network.nic_mut(interface) else {
            return Err(format!("unknown network interface '{interface}'"));
        };
        let wifi = nic
            .wifi
            .get_or_insert_with(Default::default);
        wifi.scan_results = entries;
        Ok(())
    }

    pub fn select_scanned_wifi(
        &mut self,
        interface: &str,
        ssid: &str,
        password: Option<&str>,
    ) -> Result<(), String> {
        let Some(nic) = self.network.nic_mut(interface) else {
            return Err(format!("unknown network interface '{interface}'"));
        };
        let Some(entry) = nic
            .wifi
            .as_ref()
            .and_then(|wifi| wifi.scan_results.iter().find(|entry| entry.ssid == ssid).cloned())
        else {
            return Err(format!("SSID '{ssid}' has not been discovered on {interface}"));
        };
        self.set_wifi_credentials(interface, ssid, entry.security, password)
    }

    pub fn scan_wifi(
        &mut self,
        interface: &str,
        integration: &mut dyn NetworkIntegration,
    ) -> Result<Vec<WifiScanEntry>, String> {
        let entries = integration.scan_wifi(interface)?;
        self.set_wifi_scan_results(interface, entries.clone())?;
        Ok(entries)
    }

    pub fn check_connectivity(
        &mut self,
        integration: &mut dyn NetworkIntegration,
    ) -> Result<ConnectivityStatus, String> {
        let status = integration.check_connectivity(&self.network)?;
        self.network.connectivity = status;
        Ok(status)
    }

    pub fn apply_network(&self, integration: &mut dyn NetworkIntegration) -> Result<(), String> {
        integration.apply(&self.network)
    }

    pub fn set_route_precedence(&mut self, names: &[String]) -> Result<(), String> {
        self.network.set_route_precedence(names)
    }

    pub fn set_nameservers(&mut self, servers: Vec<String>) -> Result<(), String> {
        self.network.nameservers = servers;
        self.network.validate().map_err(|errors| errors.join("\n"))?;
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn validate_network_state(&self) -> Result<(), String> {
        self.network.validate().map_err(|errors| errors.join("\n"))
    }

    // ---- package source / pkgIndexPubkey ----

    pub fn set_package_index_pubkey(&mut self, pubkey_hex: Option<&str>) -> Result<(), String> {
        match pubkey_hex {
            None => self.package_source.pubkey_hex = None,
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.len() != 64
                    || !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err("package index public key must be 64 hex characters".to_owned());
                }
                self.package_source.pubkey_hex = Some(trimmed.to_ascii_lowercase());
            }
        }
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    pub fn set_package_source_local(&mut self) {
        self.package_source.source = PackageSource::LocalCatalog;
        self.package_source.index_path = None;
        self.package_source.verified = false;
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
    }

    pub fn set_remote_package_source(
        &mut self,
        endpoint: &str,
        index_path: Option<&str>,
        pubkey_hex: Option<&str>,
    ) -> Result<(), String> {
        let endpoint = endpoint.trim();
        if endpoint.is_empty()
            || endpoint.bytes().any(|byte| byte < 0x21 || byte == 0x7f)
        {
            return Err("remote package source endpoint must be non-empty without whitespace".to_owned());
        }
        if let Some(rest) = endpoint.split_once("://").map(|(_, rest)| rest)
            && rest.split('/').next().is_some_and(|authority| authority.contains('@'))
        {
            return Err("remote package source URL must not contain credentials".to_owned());
        }
        if endpoint.contains("password=") || endpoint.contains("token=") {
            return Err("remote package source URL must not contain credentials".to_owned());
        }
        self.package_source.source =
            PackageSource::RemoteSignedIndex { endpoint: endpoint.to_owned() };
        self.package_source.index_path = index_path.map(str::to_owned);
        self.package_source.verified = false;
        if let Some(pubkey) = pubkey_hex {
            self.package_source.pubkey_hex = None;
            self.set_package_index_pubkey(Some(pubkey))?;
        }
        self.user_customized_nix = false;
        self.regenerate_or_patch_nix();
        Ok(())
    }

    // ---- reset confirmation ----

    pub fn is_reentry(&self) -> bool {
        self.reentry
    }

    pub fn reset_confirmed(&self) -> bool {
        self.factory_reset_authorized()
    }

    pub fn reset_warning(&self) -> String {
        self.reset_warning_text()
    }

    pub fn reset_warning_text(&self) -> String {
        if self.reentry {
            "gen-0000 re-entry: applying this installer erases ALL prior users, credentials, configurations, domains and user data. The old node cannot be recovered. Type ERASE and tick the confirmation box to proceed.".to_owned()
        } else {
            "This is a destructive factory install: applying erases any prior provisioning and seeds a fresh generation. Merely entering the wizard changes nothing until final confirmation.".to_owned()
        }
    }

    pub fn reset_phrase_required(&self) -> bool {
        self.reentry
    }

    pub fn reset_confirmation_required(&self) -> bool {
        true
    }

    pub fn reset_confirmation_satisfied(&self) -> bool {
        self.reset_ack_checkbox
            && (!self.reset_phrase_required() || self.reset_confirm_phrase.trim() == RESET_CONFIRM_PHRASE)
    }

    pub fn set_reset_acknowledged(&mut self, acknowledged: bool) {
        self.reset_ack_checkbox = acknowledged;
        self.reset_authorized = self.reset_confirmation_satisfied();
    }

    pub fn set_reset_phrase(&mut self, phrase: impl Into<String>) {
        self.reset_confirm_phrase = phrase.into();
        self.reset_authorized = self.reset_confirmation_satisfied();
    }

    /// Explicit destructive confirmation authorization; distinct from the
    /// additive install's `--yes` flag.
    pub fn confirm_destructive_reset(
        &mut self,
        checkbox: bool,
        typed_phrase: &str,
    ) -> Result<(), String> {
        if !checkbox {
            return Err("reset confirmation checkbox must be ticked".to_owned());
        }
        if self.reset_phrase_required() && typed_phrase.trim() != RESET_CONFIRM_PHRASE {
            return Err(format!(
                "gen-0000 re-entry requires typing exactly '{RESET_CONFIRM_PHRASE}'"
            ));
        }
        self.reset_ack_checkbox = true;
        if self.reset_phrase_required() {
            self.reset_confirm_phrase = typed_phrase.trim().to_owned();
        }
        self.reset_authorized = true;
        Ok(())
    }

    pub fn revoke_reset_authorization(&mut self) {
        self.reset_ack_checkbox = false;
        self.reset_confirm_phrase.clear();
        self.reset_authorized = false;
    }

    pub fn factory_reset_authorized(&self) -> bool {
        self.reset_authorized && self.reset_confirmation_satisfied()
    }

    // ---- hardware / Nix build ----

    pub fn build_draft_spec(&self) -> NodeSpec {
        let dev_base = self.active_disk().map(|disk| disk.dev_dir.as_str()).unwrap_or("/dev/sdC0");
        let join = self.topology == TopologyChoice::JoinExistingDomain;
        let whole_disk_fossil = self.fossil_root_device.is_some();
        let same_card = self.same_card_root_device.clone();
        let same_card_root = same_card.is_some();
        let diskless = self.ephemeral_diskless;
        let enabled = |id: &str| self.enabled_contributors.contains(id);
        let venti = enabled("venti") && !diskless;
        let fossil = enabled("fossil") && !diskless;
        let cpu = enabled("cpu") && !whole_disk_fossil;
        let migration_enable = enabled("cpu-migration");
        let gpu = enabled("gpu");
        let desktop = enabled("desktop");
        let audio_enable = enabled("audio");
        let audio_export_sink = enabled("audio-export") && audio_enable;
        let audio_mux = enabled("audio-mux");
        let webfs = enabled("webfs");
        let dmz_web = enabled("dmz-web");
        let dmz_enroll = enabled("dmz-enroll");
        let dmz_edge = enabled("dmz-edge");
        let roads_enable = enabled("roads");
        let enrollsrv_enable = enabled("enrollsrv");
        let crlsync_enable = enabled("crlsync") && !whole_disk_fossil;
        let auto_upgrade = enabled("auto-upgrade") && !whole_disk_fossil;
        let git_enable = enabled("programs-git") && !whole_disk_fossil;
        let starship_enable = enabled("programs-starship");
        let gfx05_enable = enabled("programs-gfx05");
        let toolchain_enable = enabled("programs-toolchain");
        let discover_enable = enabled("mesh-discover") && !whole_disk_fossil;
        let r9sl = enabled("r9sl");
        let plumber_enable = enabled("desktop-plumber");
        let bar_enable = enabled("desktop-bar");
        let fbcons_enable = enabled("desktop-fbcons");
        let export_remote_rio = enabled("desktop-export-rio");
        let cc_agent = if enabled("cc-agent-always") { "always" } else { "auto" };
        let unlock_policy = if join {
            UnlockPolicy::PlatformSeed
        } else if self.topology == TopologyChoice::CompanySeedDa {
            UnlockPolicy::DualOperator
        } else {
            self.unlock_policy
        };
        let authority_mode = if dmz_enroll {
            AuthorityMode::SubordinateEnroll
        } else if self.topology == TopologyChoice::CompanySeedDa {
            AuthorityMode::CompanySeed
        } else {
            AuthorityMode::Standalone
        };
        let nvram_partition = if diskless {
            "ram-ephemeral".to_owned()
        } else {
            format!("{dev_base}/r9nvram")
        };
        let draft_arch = Arch::parse(&self.hw.arch).unwrap_or(Arch::X86_64);
        let audio_enabled_mux = audio_mux;
        let role_selection = pkgs::RoleAutoWire {
            cpu,
            cpu_migration: migration_enable,
            gpu,
            gpu_infer: gpu && enabled("gpu-infer"),
            venti,
            fossil,
            desktop,
            desktop_plumber: plumber_enable,
            desktop_export_rio: export_remote_rio,
            roads: roads_enable,
            enrollsrv: enrollsrv_enable,
            crlsync: crlsync_enable,
            webfs,
            upas: enabled("upas"),
            desktop_bar: bar_enable,
            desktop_fbcons: fbcons_enable,
            audio_export_sink,
            audio_mux: audio_enabled_mux,
            chat: enabled("chat"),
            r9sl,
            cc_agent_always: cc_agent == "always",
            auto_upgrade,
            discover: discover_enable,
            mesh_authority: !join && enabled("mesh-authority"),
            dmz_web,
            dmz_enroll,
            dmz_edge,
            git: git_enable,
            starship: starship_enable,
            gfx05: gfx05_enable,
            user_packages: Vec::new(),
        };
        let mut emitted_packages: BTreeSet<String> =
            pkgs::BASE_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()).collect();
        emitted_packages.extend(self.effective_system_packages());
        emitted_packages.extend(pkgs::role_system_packages(&role_selection));
        if toolchain_enable {
            emitted_packages.extend(pkgs::toolchain_system_packages(
                true,
                &self.toolchain_backend,
                self.toolchain_clang,
            ));
        }
        let emitted_source_trees: Vec<String> =
            self.effective_source_trees().into_iter().collect();
        let mut users = BTreeMap::new();
        let mut principals = BTreeMap::new();
        if Self::validate_username(&self.first_user.username).is_ok() {
            let name = self.first_user.username.clone();
            principals.insert(
                name.clone(),
                PrincipalSpec {
                    uid: self.first_user.uid.clone(),
                    groups: self.first_user.groups.clone(),
                    home: self.first_user.home.clone(),
                },
            );
            users.insert(
                name,
                UserSpec {
                    home: self.first_user.home.clone(),
                    groups: self.first_user.groups.clone(),
                    packages: self.first_user.packages.clone(),
                    shell: self.first_user.shell.clone(),
                    profile: None,
                },
            );
        }
        let auto_start_selected = !self.auto_start_apps_selected().is_empty();
        let auto_launch = if auto_start_selected {
            Vec::new()
        } else {
            self.desktop.auto_launch.clone()
        };
        let startup_windows = self.startup_windows();
        let mut desktop_plumber = DesktopPlumberSpec {
            enable_r9_enroll: true,
            enable: plumber_enable,
            rules_files: vec!["/sys/lib/plumb/basic".to_owned()],
            extra_rules: Vec::new(),
        };
        if !desktop {
            desktop_plumber.enable = false;
        }
        let default_platform = match draft_arch {
            Arch::Aarch64 => "virt",
            Arch::X86_64 => "q35",
            Arch::Riscv64 => "orangepi_rv2",
        };
        let join_ca = self.root_ca_pub_hex.clone();
        let authority_root_ca = if join {
            None
        } else {
            Some(join_ca.clone().unwrap_or_else(|| "0".repeat(64)))
        };
        NodeSpec {
            state_version: STATE_VERSION.to_owned(),
            arch: draft_arch,
            hardware: HardwareSpec {
                platform: default_platform.to_owned(),
                dtb: None,
                drivers: r9_nixcfg::schema::HardwareDriversSpec::default(),
                extra_kernel_features: Vec::new(),
                kernel_features: Vec::new(),
            },
            rootfs_score: None,
            auto_upgrade,
            sysname: self.sysname.clone(),
            domain: self.domain.clone(),
            require_no_legacy: true,
            nvram_partition,
            unlock_policy,
            kernel_params: Vec::new(),
            boot_activation: r9_nixcfg::schema::BootActivationSpec {
                pre_activation_commands: Vec::new(),
                post_boot_commands: Vec::new(),
                kernel_profile: r9_nixcfg::schema::default_kernel_profile(draft_arch.as_str())
                    .to_owned(),
                service: r9_nixcfg::schema::BootService::Terminal,
            },
            activation_scripts: BTreeMap::new(),
            activation_continue_on_error: Vec::new(),
            auto_upgrade_allow_reboot: false,
            boot_loader: BootLoaderSpec {
                partition: "/dev/sdC0/9fat".to_owned(),
                max_generations: 10,
                firmware: match draft_arch {
                    Arch::Aarch64 => "virt".to_owned(),
                    Arch::X86_64 => "uefi".to_owned(),
                    Arch::Riscv64 => "opensbi".to_owned(),
                },
            },
            boot_root: BootRootSpec {
                method: if fossil || whole_disk_fossil || same_card_root {
                    "fossil".to_owned()
                } else {
                    "paqfs".to_owned()
                },
                device: self.fossil_root_device.clone().or(same_card),
                index_device: None,
                budget_mib: 64,
            },
            boot_swap: BootSwapSpec { partition: None, ram_tier_mib: 64, encrypted: true },
            boot_debug: BootDebugSpec {
                smp: 2,
                flags: Vec::new(),
                console: "uart".to_owned(),
                aead_loopback: false,
            },
            disks_devices: BTreeMap::new(),
            initrd: r9_nixcfg::schema::BootInitrdSpec {
                profile: r9_nixcfg::schema::InitrdProfile::Local,
                packages: self.effective_initrd_packages(),
            },
            environment: EnvironmentSpec {
                system_packages: emitted_packages.into_iter().collect(),
                source_trees: emitted_source_trees,
                variables: if whole_disk_fossil {
                    BTreeMap::from([("PATH".to_owned(), "/bin".to_owned())])
                } else {
                    BTreeMap::new()
                },
                namespace_extra_binds: Vec::new(),
            },
            pkg_index: self.package_source.index_path.clone(),
            pkg_index_pubkey: self.package_source.pubkey_hex.clone(),
            interfaces: BTreeMap::new(),
            nameservers: Vec::new(),
            dhcp_enable: false,
            ipv6_slaac: true,
            ndb_extra_lines: Vec::new(),
            time_zone: "UTC".to_owned(),
            ntp_enable: true,
            ntp_servers: Vec::new(),
            authority: AuthoritySpec {
                enable: !join,
                mode: authority_mode,
                root_ca_pub: authority_root_ca,
                active_signing_kid: if authority_mode == AuthorityMode::CompanySeed { 2 } else { 1 },
                cluster_psk_ref: if self.topology == TopologyChoice::CompanySeedDa {
                    Some(format!("nvram://{}/cluster-psk", self.domain))
                } else {
                    None
                },
                crl_validity_hours: 168,
                fleet_nodes_dir: if self.topology == TopologyChoice::CompanySeedDa {
                    Some("/cfg/fleet/nodes".to_owned())
                } else {
                    None
                },
                attenuated_groups: if dmz_enroll { vec!["members".to_owned()] } else { Vec::new() },
            },
            join: JoinSpec {
                enable: join,
                authority_endpoints: self.join_endpoints.clone(),
                root_ca_pub: if join { join_ca } else { None },
                enrollment_method: self.join_method,
                token_file: if join && self.join_method == EnrollmentMethod::TokenFile {
                    Some(format!("{}/bootstrap.r9tok", self.stage_dir.display()))
                } else {
                    None
                },
                bundle_file: if join && self.join_method == EnrollmentMethod::OfflineBundle {
                    Some(
                        self.join_bundle_path
                            .clone()
                            .unwrap_or_else(|| format!("{}/approved.r9join", self.stage_dir.display())),
                    )
                } else {
                    None
                },
                requested_groups: self.requested_groups.clone(),
            },
            discover: DiscoverSpec {
                enable: discover_enable,
                auto_mount_dom: true,
                unhealthy_after_sec: 30,
                dead_after_sec: 330,
                soft_union_mounts: true,
                mesh_scale: None,
            },
            rbac: r9_nixcfg::schema::RbacQuotaSpec::default(),
            security: SecuritySpec {
                factotum: FactotumSpec {
                    vault_path: None,
                    auto_reload_crl: true,
                    resident_profile: None,
                    supervise: true,
                },
                rbac: RbacSpec {
                    enable: false,
                    policy_path: None,
                    trust_key_path: None,
                    membership_path: None,
                },
            },
            programs: ProgramsSpec {
                git: GitSpec {
                    enable: git_enable,
                    geometric_factor: 2,
                    pack_cache_mib: 16,
                    allow_full_repack: false,
                    default_branch: "main".to_owned(),
                    user_name: None,
                    user_email: None,
                },
                toolchain: ToolchainSpec {
                    enable: toolchain_enable,
                    rustc_backend: self.toolchain_backend.clone(),
                    clang_enable: self.toolchain_clang,
                    apex_sysroot: "/sys/lib/apex".to_owned(),
                    vendor_dir: "/sys/src/r9/vendor".to_owned(),
                    pipe_proc_macros: true,
                },
                rc: RcSpec::default(),
                starship: StarshipSpec { enable: starship_enable, ..StarshipSpec::default() },
                gfx05: Gfx05Spec { enable: gfx05_enable },
            },
            users: UsersSpec { principals, users },
            services: ServiceRoles {
                venti: VentiRole {
                    enable: venti,
                    listen_addr: "tcp!*!17034".to_owned(),
                    arenas: vec![format!("{dev_base}/arenas0")],
                    index: vec![format!("{dev_base}/isect0")],
                    bloom_mib: 256,
                    compression: "zstd:3".to_owned(),
                    budget_mib: 64,
                    gc_interval: "24h".to_owned(),
                    trim_enable: true,
                    beacon_enable: true,
                    beacon_instance: "main".to_owned(),
                    beacon_required_groups: Vec::new(),
                    beacon_tags: vec!["blake3".to_owned(), "zstd".to_owned()],
                },
                fossil: FossilRole {
                    enable: fossil,
                    partition: Some(format!("{dev_base}/fossil")),
                    venti_target: if venti { "local".to_owned() } else { "discover".to_owned() },
                    snapshot_interval: "15m".to_owned(),
                    listen_addr: "tcp!*!564".to_owned(),
                    index_partition: None,
                    budget_mib: 64,
                    rbac_policy: None,
                    rbac_key: None,
                    ctl_path: "/adm/ctl".to_owned(),
                    beacon_enable: true,
                    beacon_instance: "main".to_owned(),
                    beacon_required_groups: Vec::new(),
                    beacon_tags: vec!["qtleased".to_owned(), "bulkpage".to_owned()],
                },
                cpu: CpuRole {
                    enable: cpu,
                    export_root: "/".to_owned(),
                    required_groups: vec!["compute".to_owned()],
                    migration_enable,
                    migration: MigrationSpec {
                        enable: migration_enable,
                        max_concurrent_in: 4,
                        listen_addr: "0.0.0.0:17039".to_owned(),
                        mode: MigrationMode::Live,
                        max_pre_copy_rounds: 8,
                        stop_and_copy_threshold_pages: 256,
                        cutover_deadline_ms: 2000,
                        evacuate_on_drain: true,
                    },
                },
                rexec: RexecSpec::default(),
                gpu: GpuRole {
                    enable: gpu,
                    devices: vec![0],
                    headless: !desktop,
                    required_groups: vec!["gpu".to_owned()],
                    infer_daemon: gpu && enabled("gpu-infer"),
                },
                desktop: DesktopRole {
                    enable: desktop,
                    window_manager: self.desktop.window_manager.clone(),
                    vdbar_enable: self.desktop.vdbar_enable,
                    local_workspaces: self.desktop.local_workspaces,
                    auto_launch,
                    startup_windows,
                    export_remote_rio,
                    bar: DesktopBarSpec { enable: bar_enable, ..self.desktop.bar.clone() },
                    plumber: desktop_plumber,
                    fbcons: DesktopFbconsSpec {
                        enable: fbcons_enable && desktop,
                        font: self.desktop.fbcons_font.clone(),
                    },
                    settings: self.desktop.settings.clone(),
                },
                audio: AudioRole {
                    enable: audio_enable,
                    export_sink: audio_export_sink,
                    instance: self.sysname.clone(),
                    hw_delay_ms: 12,
                    mux: AudioMuxSpec {
                        enable: audio_mux,
                        sample_rate: 48000,
                        channels: 2,
                        buffer_ms: 20,
                    },
                },
                r9sl: R9SlRole {
                    enable: r9sl,
                    vcpus: 4,
                    memory_mib: 4096,
                    kernel: match draft_arch {
                        Arch::Aarch64 | Arch::Riscv64 => "/boot/linux/Image".to_owned(),
                        Arch::X86_64 => "/boot/linux/bzImage".to_owned(),
                    },
                    initramfs: "/boot/linux/initramfs-waybridge.cpio.zst".to_owned(),
                    shared_mounts: BTreeMap::from([("r9host".to_owned(), "/usr".to_owned())]),
                    seamless_wayland: true,
                },
                dmz: DmzRoles {
                    web_enable: dmz_web,
                    enroll_enable: dmz_enroll,
                    edge_enable: dmz_edge,
                },
                roads: RoadsSpec {
                    enable: roads_enable,
                    listen_addr: "tcp!*!17044".to_owned(),
                    issuer_url: None,
                    store_path: "/cfg/r9/roads".to_owned(),
                    crl_publish_interval_sec: 300,
                },
                enrollsrv: EnrollsrvSpec {
                    enable: enrollsrv_enable,
                    listen_addr: "tcp!*!17038".to_owned(),
                    ticket_store_path: "/cfg/r9/enroll/tickets".to_owned(),
                    cert_ttl_hours: 720,
                },
                crlsync: CrlsyncSpec {
                    enable: crlsync_enable,
                    poll_interval_sec: 60,
                    key_file: None,
                    sources: Vec::new(),
                    target_path: "/cfg/r9/revoked.roar".to_owned(),
                },
                webfs: WebfsSpec {
                    enable: webfs,
                    mount_point: "/mnt/web".to_owned(),
                    srv_name: Some("webfs".to_owned()),
                    user_agent: "r9-webfs/1.0".to_owned(),
                    timeout_ms: 30000,
                    max_redirects: 10,
                },
                upas: UpasSpec {
                    enable: enabled("upas"),
                    maildir: "/mail/box".to_owned(),
                    face_dict: "/lib/face/.dict".to_owned(),
                    imap: UpasImapSpec {
                        enable: enabled("upas-imap"),
                        listen_addr: "tcp!*!143".to_owned(),
                    },
                    smtp_enable: false,
                },
                chat: ChatSpec { enable: enabled("chat"), srv_name: "chat".to_owned() },
                cc_agent: cc_agent.to_owned(),
            },
        }
    }

    fn apply_legacy_role_changes(&mut self) {
        let current = self.roles.clone();
        let snapshot = self.role_snapshot.clone();
        let changes: [(&'static str, bool, bool); 10] = [
            ("venti", current.venti, snapshot.venti),
            ("fossil", current.fossil, snapshot.fossil),
            ("cpu", current.cpu, snapshot.cpu),
            ("gpu", current.gpu, snapshot.gpu),
            ("desktop", current.desktop, snapshot.desktop),
            ("audio-export", current.audio_export, snapshot.audio_export),
            ("r9sl", current.r9sl, snapshot.r9sl),
            ("dmz-web", current.dmz_web, snapshot.dmz_web),
            ("dmz-enroll", current.dmz_enroll, snapshot.dmz_enroll),
            ("dmz-edge", current.dmz_edge, snapshot.dmz_edge),
        ];
        let mut changed_any = false;
        for (id, now, before) in changes {
            if now == before {
                continue;
            }
            changed_any = true;
            self.explicit_contributor_choices.insert(id.to_owned(), now);
            if now {
                self.enable_contributor_internal(id, false);
            } else {
                self.enabled_contributors.remove(id);
                self.remove_placements_for_contributor(id);
            }
        }
        if changed_any {
            self.reevaluate_dynamic_defaults();
        }
    }

    fn sync_roles_from_contributors(&mut self) {
        self.roles = RoleToggles {
            venti: self.contributor_enabled("venti"),
            fossil: self.contributor_enabled("fossil"),
            cpu: self.contributor_enabled("cpu"),
            gpu: self.contributor_enabled("gpu"),
            desktop: self.contributor_enabled("desktop"),
            audio_export: self.contributor_enabled("audio-export"),
            r9sl: self.contributor_enabled("r9sl"),
            dmz_web: self.contributor_enabled("dmz-web"),
            dmz_enroll: self.contributor_enabled("dmz-enroll"),
            dmz_edge: self.contributor_enabled("dmz-edge"),
        };
        self.role_snapshot = self.roles.clone();
    }

    /// Regenerates `hardware.nix` and emits or losslessly patches
    /// `configuration.nix`, then validates both through `r9-nixcfg`.
    pub fn regenerate_or_patch_nix(&mut self) {
        self.apply_legacy_role_changes();
        self.reevaluate_dynamic_defaults();
        self.sync_roles_from_contributors();
        self.last_hostname_error = self.hostname_error();
        self.last_identity_errors = self.identity_errors();

        let partitions = self.planned_partitions();
        self.hardware_nix_buf = emit_hardware_nix_with_network(
            &self.hw,
            self.active_disk(),
            &partitions,
            self.ephemeral_diskless,
            &self.network,
        );

        let draft = self.build_draft_spec();
        if !self.user_customized_nix || self.config_nix_buf.is_empty() {
            self.config_nix_buf = emit_configuration_nix(&draft);
        } else {
            let patches: [(&[&str], NixValue); 12] = [
                (&["networking", "sysname"], NixValue::Str(self.sysname.clone())),
                (&["networking", "domain"], NixValue::Str(self.domain.clone())),
                (&["boot", "nvram", "partition"], NixValue::Str(draft.nvram_partition.clone())),
                (&["services", "venti", "enable"], NixValue::Bool(draft.services.venti.enable)),
                (&["services", "fossil", "enable"], NixValue::Bool(draft.services.fossil.enable)),
                (&["services", "cpu", "enable"], NixValue::Bool(draft.services.cpu.enable)),
                (&["services", "gpu", "enable"], NixValue::Bool(draft.services.gpu.enable)),
                (&["services", "desktop", "enable"], NixValue::Bool(draft.services.desktop.enable)),
                (&["services", "audio", "enable"], NixValue::Bool(draft.services.audio.enable)),
                (&["services", "r9sl", "enable"], NixValue::Bool(draft.services.r9sl.enable)),
                (
                    &["system", "pkgIndexPubkey"],
                    draft
                        .pkg_index_pubkey
                        .clone()
                        .map_or(NixValue::Null, NixValue::Str),
                ),
                (
                    &["system", "pkgIndex"],
                    draft.pkg_index.clone().map_or(NixValue::Null, NixValue::Str),
                ),
            ];
            for (path, value) in patches {
                if let Ok(patched) = patch_nix_attr_lossless(&self.config_nix_buf, path, &value) {
                    self.config_nix_buf = patched;
                }
            }
            let ca_path: &[&str] = if draft.authority.enable {
                &["mesh", "authority", "rootCaPub"]
            } else {
                &["mesh", "join", "rootCaPub"]
            };
            if let Some(ca) = &self.root_ca_pub_hex
                && let Ok(patched) = patch_nix_attr_lossless(
                    &self.config_nix_buf,
                    ca_path,
                    &NixValue::Str(ca.clone()),
                )
            {
                self.config_nix_buf = patched;
            }
        }
        self.revalidate_buffers();
    }

    pub fn on_user_edited_config_nix(&mut self, text: String) {
        self.config_nix_buf = text;
        self.user_customized_nix = true;
        self.revalidate_buffers();
    }

    pub fn memory_loader(&self) -> MemoryLoader {
        let config_path = self.stage_dir.join("configuration.nix");
        let mut loader = MemoryLoader::new();
        loader.insert(config_path.to_string_lossy().as_ref(), &self.config_nix_buf);
        loader.insert(
            self.stage_dir.join("hardware.nix").to_string_lossy().as_ref(),
            &self.hardware_nix_buf,
        );
        loader
    }

    pub fn revalidate_buffers(&mut self) -> Option<EvaluatedGeneration> {
        let config_path = self.stage_dir.join("configuration.nix");
        let loader = self.memory_loader();
        match evaluate_node_config(&loader, config_path.to_string_lossy().as_ref(), &self.hw.arch) {
            Ok(generation) => {
                self.last_validation = Ok(generation.generation_blake3.clone());
                self.last_error = None;
                Some(generation)
            }
            Err(error) => {
                self.last_validation = Err(error.to_string());
                self.last_error = Some(error.to_string());
                None
            }
        }
    }

    /// Writes both `.nix` files, reads them back byte-for-byte, and validates
    /// the on-disk pair through `StdFsLoader`.
    pub fn write_stage_files(&self) -> Result<EvaluatedGeneration, String> {
        fs::create_dir_all(&self.stage_dir)
            .map_err(|e| format!("mkdir {}: {e}", self.stage_dir.display()))?;
        let hardware_path = self.stage_dir.join("hardware.nix");
        let config_path = self.stage_dir.join("configuration.nix");
        fs::write(&hardware_path, &self.hardware_nix_buf)
            .map_err(|e| format!("write {}: {e}", hardware_path.display()))?;
        fs::write(&config_path, &self.config_nix_buf)
            .map_err(|e| format!("write {}: {e}", config_path.display()))?;

        let read_back_hardware = fs::read_to_string(&hardware_path)
            .map_err(|e| format!("read {}: {e}", hardware_path.display()))?;
        let read_back_config = fs::read_to_string(&config_path)
            .map_err(|e| format!("read {}: {e}", config_path.display()))?;
        if read_back_hardware != self.hardware_nix_buf || read_back_config != self.config_nix_buf {
            return Err("staged .nix files did not round-trip byte-for-byte".to_owned());
        }

        let generation =
            evaluate_node_config(&StdFsLoader, config_path.to_string_lossy().as_ref(), &self.hw.arch)
                .map_err(|e| format!("staged configuration failed to evaluate: {e}"))?;
        Ok(generation)
    }

    // ---- derived package closure / staging / validators ----

    pub fn package_closure(&self) -> PackageClosure {
        let mut system: BTreeSet<String> =
            pkgs::BASE_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()).collect();
        system.extend(self.effective_system_packages());
        if self.contributor_enabled("programs-toolchain") {
            system.extend(pkgs::toolchain_system_packages(
                true,
                &self.toolchain_backend,
                self.toolchain_clang,
            ));
        }
        PackageClosure {
            arch: normalize_arch(&self.hw.arch),
            initrd: self.effective_initrd_packages(),
            system: system.into_iter().collect(),
            source_trees: self.effective_source_trees().into_iter().collect(),
            pkg_index: self.package_source.index_path.clone(),
            pkg_index_pubkey: self.package_source.pubkey_hex.clone(),
        }
    }

    pub fn staging_contract(&self) -> StagingContract {
        StagingContract::new(self.stage_dir.clone(), self.package_closure())
    }

    pub fn selected_closure(&self) -> PackageClosure {
        self.package_closure()
    }

    pub fn pre_erasure_package_staging_contract(&self) -> StagingContract {
        self.staging_contract()
    }

    pub fn pre_erasure_staging_contract(&self) -> StagingContract {
        self.staging_contract()
    }

    pub fn validate_layer1_contributor_closure(&self) -> Result<(), String> {
        catalog::ClosureValidation { errors: self.closure_errors() }.into_result()
    }

    pub fn closure_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let effective_packages = self.effective_system_packages();
        let effective_sources = self.effective_source_trees();
        let effective_initrd = self.effective_initrd_packages();
        let enabled_ids: Vec<&str> = self.enabled_contributors.iter().map(String::as_str).collect();
        let emitted_spec = self.build_draft_spec();
        for id in &self.enabled_contributors {
            let Some(record) = pkgs::lookup_contributor(id) else {
                errors.push(format!("enabled contributor '{id}' is not in the catalog"));
                continue;
            };
            let arch = normalize_arch(&self.hw.arch);
            if !record.arches.contains(&arch.as_str()) {
                errors.push(format!(
                    "contributor '{id}' is not supported on architecture '{}'",
                    self.hw.arch
                ));
            }
            for required in record.requires {
                if !self.enabled_contributors.contains(*required) {
                    errors.push(format!("contributor '{id}' requires contributor '{required}'"));
                }
            }
            for conflict in record.conflicts {
                if self.enabled_contributors.contains(*conflict) {
                    errors.push(format!("contributor '{id}' conflicts with '{conflict}'"));
                }
            }
            for package in record.required_packages {
                if !effective_packages.contains(*package) {
                    errors.push(format!(
                        "contributor '{id}' requires package '{package}' missing from effective packages"
                    ));
                }
                if !emitted_spec.environment.system_packages.iter().any(|name| name == package) {
                    errors.push(format!(
                        "contributor '{id}' requires package '{package}' missing from the emitted systemPackages closure"
                    ));
                }
            }
            for tree in record.required_source_trees {
                if !effective_sources.contains(*tree) {
                    errors.push(format!(
                        "contributor '{id}' requires source tree '{tree}' missing from effective source trees"
                    ));
                }
                if !emitted_spec.environment.source_trees.iter().any(|name| name == tree) {
                    errors.push(format!(
                        "contributor '{id}' requires source tree '{tree}' missing from the emitted sourceTrees closure"
                    ));
                }
            }
            for cond in record.conditional_source_trees {
                if self.enabled_contributors.contains(cond.requires)
                    && !effective_sources.contains(cond.tree)
                {
                    errors.push(format!(
                        "contributor '{id}' conditionally requires source tree '{}' missing from effective source trees",
                        cond.tree
                    ));
                }
            }
            for initrd in record.initrd_packages {
                if !effective_initrd.iter().any(|name| name == *initrd) {
                    errors.push(format!(
                        "contributor '{id}' requires initrd package '{initrd}' missing from initrd packages"
                    ));
                }
            }
        }
        // Auto-start apps: each selected app's command maps to a selected package.
        let selected_apps = self.auto_start_apps_selected();
        if !selected_apps.is_empty() && !self.contributor_enabled("desktop") {
            errors.push("auto-start apps require the desktop service".to_owned());
        }
        for app in &selected_apps {
            if !effective_packages.contains(app.package) {
                errors.push(format!(
                    "auto-start app '{}' requires package '{}' missing from effective packages",
                    app.id, app.package
                ));
            }
        }
        for placement in self.placements() {
            let known_app = placement
                .app_id
                .as_deref()
                .and_then(catalog::lookup_auto_start_app);
            let Some(app) = known_app else {
                errors.push(format!(
                    "startup placement '{}' is not linked to a selected auto-start app",
                    placement.command
                ));
                continue;
            };
            if !effective_packages.contains(app.package) {
                errors.push(format!(
                    "startup placement for '{}' requires missing package '{}'",
                    placement.command, app.package
                ));
            }
            if let Err(error) = placement.validate() {
                errors.push(format!("startup placement '{}': {error}", placement.command));
            }
        }
        // Desktop launch assets / conditional fonts.
        if self.contributor_enabled("desktop") {
            let raw = self.desktop.settings.to_raw();
            if raw.font_source == FontSource::Ttf.as_str()
                && !effective_sources.contains(pkgs::NERD_FONT_SOURCE_TREE)
            {
                errors.push(format!(
                    "desktop TTF font requires source tree '{}'",
                    pkgs::NERD_FONT_SOURCE_TREE
                ));
            }
            if raw.background_image.as_deref().is_some_and(|path| path.starts_with("/lib/wallpaper/"))
                && !effective_sources.contains("r9-wallpapers")
            {
                errors.push("desktop wallpaper requires source tree 'r9-wallpapers'".to_owned());
            }
            if !self.auto_start_apps_selected().is_empty() {
                // Every selected app must have a placement and therefore a startupWindow.
                for app in &self.auto_start_apps_selected() {
                    if !self.placements().iter().any(|placement| placement.app_id.as_deref() == Some(app.id)) {
                        errors.push(format!("selected auto-start app '{}' has no window placement", app.id));
                    }
                }
            }
        }
        // Raw initrd boot/fossilsrv requirements retained deliberately.
        if !effective_initrd.iter().any(|name| name == "boot") {
            errors.push("boot.initrd must retain the raw 'boot' package".to_owned());
        }
        if self.contributor_enabled("fossil") && !effective_initrd.iter().any(|name| name == "fossilsrv") {
            errors.push("local Fossil requires raw initrd 'fossilsrv'".to_owned());
        }
        // Reverse index closure consistency.
        let closure = pkgs::contributor_closure(&enabled_ids);
        for package in closure.packages {
            if !effective_packages.contains(&package) {
                errors.push(format!(
                    "catalog reverse index requires package '{package}' not in effective closure"
                ));
            }
        }
        if self.topology != TopologyChoice::JoinExistingDomain
            && !self.enabled_contributors.contains("mesh-authority")
        {
            errors.push("topology requires the mesh-authority contributor".to_owned());
        }
        if self.ephemeral_diskless
            && (self.contributor_enabled("venti") || self.contributor_enabled("fossil"))
        {
            errors.push("diskless ram-ephemeral mode cannot host venti/fossil".to_owned());
        }
        errors
    }

    pub fn validate_layer2_nixcfg(&self) -> Result<EvaluatedGeneration, String> {
        let config_path = self.stage_dir.join("configuration.nix");
        evaluate_node_config(
            &self.memory_loader(),
            config_path.to_string_lossy().as_ref(),
            &self.hw.arch,
        )
        .map_err(|error| error.to_string())
    }

    pub fn validate_layer3_package_index(
        &self,
        resolver: &dyn PackageIndexResolver,
    ) -> Result<(), String> {
        resolver.resolve(&self.package_closure(), &self.staging_contract())
    }

    pub fn validate_layer4_unit_requirements(
        &self,
        checker: &dyn UnitBinaryChecker,
    ) -> Result<(), String> {
        let evaluated = self.validate_layer2_nixcfg()?;
        checker.check_units(&evaluated, &self.package_closure())
    }

    pub fn validate_layer4_builtin(&self) -> Result<(), String> {
        self.validate_layer4_unit_requirements(&ClosureUnitBinaryChecker)
    }

    pub fn validate_all_layers(
        &self,
        resolver: &dyn PackageIndexResolver,
        checker: &dyn UnitBinaryChecker,
    ) -> Result<(), String> {
        self.validate_layer1_contributor_closure()?;
        self.validate_layer2_nixcfg()?;
        self.validate_layer3_package_index(resolver)?;
        self.validate_layer4_unit_requirements(checker)
    }

    pub fn validate_install_readiness(&self) -> Result<(), String> {
        let mut errors = Vec::new();
        errors.extend(self.identity_errors());
        if let Err(error) = Self::validate_username(&self.first_user.username) {
            errors.push(error);
        }
        if let Err(error) = Self::validate_uid(&self.first_user.uid) {
            errors.push(error);
        }
        if !self.user_password_set() {
            errors.push("first user password has not been set and confirmed".to_owned());
        }
        if let Err(error) = self.validate_desktop_settings() {
            errors.push(format!("desktop settings: {error}"));
        }
        for placement in self.placements() {
            if let Err(error) = placement.validate() {
                errors.push(format!("startup window '{}': {error}", placement.command));
            }
        }
        if let Err(error) = self.validate_network_state() {
            errors.push(error);
        }
        if let Err(error) = self.secret_safety_check() {
            errors.push(error);
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
    }

    fn stage_with_hooks(
        &mut self,
        resolver: Option<&dyn PackageIndexResolver>,
        checker: Option<&dyn UnitBinaryChecker>,
        stager: Option<&dyn PreErasurePackageStager>,
    ) -> Result<StagedInstall, String> {
        self.regenerate_or_patch_nix();
        self.validate_layer1_contributor_closure()?;
        self.validate_install_readiness()?;
        let evaluated = self.validate_layer2_nixcfg()?;
        let closure = self.package_closure();
        fs::create_dir_all(&self.stage_dir)
            .map_err(|error| format!("mkdir {}: {error}", self.stage_dir.display()))?;
        let contract = StagingContract::new(self.stage_dir.clone(), closure.clone());
        match checker {
            Some(checker) => checker.check_units(&evaluated, &closure)?,
            None => ClosureUnitBinaryChecker.check_units(&evaluated, &closure)?,
        }
        if let Some(resolver) = resolver {
            resolver.resolve(&closure, &contract)?;
        }
        let staged_evaluated = self.write_stage_files()?;
        contract.write_closure_manifest()?;
        if let Some(stager) = stager {
            stager.stage_packages(&contract)?;
        }
        Ok(StagedInstall {
            digest: staged_evaluated.generation_blake3,
            closure,
            contract,
            hardware_nix: self.hardware_nix_buf.clone(),
            configuration_nix: self.config_nix_buf.clone(),
        })
    }

    /// Validate layers 1, 2, built-in 4, write the secret-free Nix files and
    /// closure manifest, and return the frozen pre-erasure staging contract.
    pub fn validate_and_stage(&mut self) -> Result<StagedInstall, String> {
        self.stage_with_hooks(None, None, None)
    }

    /// All four validation layers plus an injected package-index resolver and
    /// actual-unit checker.
    pub fn validate_and_stage_with_hooks(
        &mut self,
        resolver: &dyn PackageIndexResolver,
        checker: &dyn UnitBinaryChecker,
    ) -> Result<StagedInstall, String> {
        self.stage_with_hooks(Some(resolver), Some(checker), None)
    }

    /// Full staging including Agent G's pre-erasure package staging hook.
    pub fn validate_and_stage_with_contract(
        &mut self,
        resolver: &dyn PackageIndexResolver,
        checker: &dyn UnitBinaryChecker,
        stager: &dyn PreErasurePackageStager,
    ) -> Result<StagedInstall, String> {
        self.stage_with_hooks(Some(resolver), Some(checker), Some(stager))
    }

    /// Host-test convenience that runs the full contract with synthetic blobs.
    pub fn validate_and_stage_for_test(
        &mut self,
        resolver: &dyn PackageIndexResolver,
        checker: &dyn UnitBinaryChecker,
    ) -> Result<StagedInstall, String> {
        self.validate_and_stage_with_contract(resolver, checker, &TestPackageStager)
    }

    // ---- review / secrets / cleanup ----

    pub fn all_secret_values(&self) -> Vec<&str> {
        let mut values = self.secrets.secret_values();
        for nic in &self.network.nics {
            if let Some(wifi) = &nic.wifi
                && let Some(password) = &wifi.password
                && !password.is_empty()
            {
                values.push(password.expose_secret());
            }
        }
        values
    }

    pub fn secret_safety_check(&self) -> Result<(), String> {
        for secret in self.all_secret_values() {
            if self.config_nix_buf.contains(secret) {
                return Err("a secret value appears in configuration.nix".to_owned());
            }
            if self.hardware_nix_buf.contains(secret) {
                return Err("a secret value appears in hardware.nix".to_owned());
            }
        }
        Ok(())
    }

    pub fn secrets_absent_from_nix(&self) -> bool {
        self.secret_safety_check().is_ok()
    }

    pub fn factory_reset_cleanup_plan(&self) -> Vec<CleanupItem> {
        vec![
            CleanupItem {
                target: "r9nvram (entire 4 MiB region)".to_owned(),
                kind: "nvram",
                preserved: false,
                reason: "zero/discard primary/operator A/B records and trailing ciphertext",
            },
            CleanupItem {
                target: "/cfg/r9/generations (except gen-0000)".to_owned(),
                kind: "generations",
                preserved: false,
                reason: "remove all configured generations and stale artifacts",
            },
            CleanupItem {
                target: "/cfg/r9/current".to_owned(),
                kind: "pointer",
                preserved: false,
                reason: "seed target root with no current generation for fresh genesis",
            },
            CleanupItem {
                target: "/adm/mesh".to_owned(),
                kind: "mesh-identity",
                preserved: false,
                reason: "erase old CA/server/user keys, domain PSKs, CRLs and enclosure tickets",
            },
            CleanupItem {
                target: "/mnt/factotum and user vault state".to_owned(),
                kind: "vault",
                preserved: false,
                reason: "old vaults and factotum sessions must not survive reinstall",
            },
            CleanupItem {
                target: "/usr and /usr/<user>".to_owned(),
                kind: "user-data",
                preserved: false,
                reason: "all prior user data is erased; no keep-data option",
            },
            CleanupItem {
                target: "/cfg/r9/enroll and invitation tickets".to_owned(),
                kind: "enrollment",
                preserved: false,
                reason: "old enrollment tickets cannot be reused",
            },
            CleanupItem {
                target: "/cfg/r9/network and Wi-Fi credentials".to_owned(),
                kind: "network",
                preserved: false,
                reason: "old Wi-Fi credentials and network state are discarded",
            },
            CleanupItem {
                target: "/tmp and service state/temp files".to_owned(),
                kind: "temporary",
                preserved: false,
                reason: "clear temporary and service state",
            },
            CleanupItem {
                target: "gen-0000 installer assets on 9fat".to_owned(),
                kind: "installer",
                preserved: true,
                reason: "preserve the factory installer recovery environment",
            },
        ]
    }

    pub fn storage_review(&self) -> StorageReview {
        let layout = self
            .planned_partitions()
            .into_iter()
            .map(|partition| (partition.name.to_owned(), partition.start_byte, partition.size_bytes))
            .collect();
        StorageReview {
            target_disk: self.active_disk().map(|disk| disk.dev_dir.clone()),
            disk_model: self.active_disk().map(|disk| disk.model.clone()),
            layout,
            ephemeral_diskless: self.ephemeral_diskless,
            preserves_installer_generation: true,
            new_generation_id: "gen-0001".to_owned(),
            default_boot_generation: "gen-0001".to_owned(),
            cleanup: self.factory_reset_cleanup_plan(),
        }
    }

    pub fn review(&self) -> InstallReview {
        let mut inherited_packages: Vec<String> = self.inherited_packages().into_iter().collect();
        inherited_packages.sort();
        let mut effective_packages: Vec<String> = self.effective_system_packages().into_iter().collect();
        effective_packages.sort();
        let mut explicit_packages: Vec<String> = self.explicit_system_packages.iter().cloned().collect();
        explicit_packages.sort();
        let mut inherited_source_trees: Vec<String> = self.inherited_source_trees().into_iter().collect();
        inherited_source_trees.sort();
        let mut effective_source_trees: Vec<String> = self.effective_source_trees().into_iter().collect();
        effective_source_trees.sort();
        let mut explicit_source_trees: Vec<String> = self.explicit_source_trees.iter().cloned().collect();
        explicit_source_trees.sort();
        InstallReview {
            topology: self.topology.as_str().to_owned(),
            sysname: self.sysname.clone(),
            domain: self.domain.clone(),
            enabled_contributors: self.enabled_contributor_ids(),
            explicit_packages,
            inherited_packages,
            effective_packages,
            explicit_source_trees,
            inherited_source_trees,
            effective_source_trees,
            desktop_changes: self.desktop_changes(),
            startup_windows: self.startup_windows(),
            first_user: self.first_user.clone(),
            hardware_nix: self.hardware_nix_buf.clone(),
            configuration_nix: self.config_nix_buf.clone(),
            secrets_absent_from_nix: self.secrets_absent_from_nix(),
            storage: self.storage_review(),
            package_closure: self.package_closure(),
        }
    }

    // ---- commit argv ----

    /// The additive install argv.  Every element must obey the 96-byte `exec`
    /// ceiling.
    pub fn install_argv(&self, rebuild_bin: &str) -> Result<Vec<String>, String> {
        self.install_argv_for_root(rebuild_bin, "/")
    }

    /// The additive install argv targeting `root` (omitting `--root` for `/`).
    pub fn install_argv_for_root(
        &self,
        rebuild_bin: &str,
        root: &str,
    ) -> Result<Vec<String>, String> {
        let config_path = self.stage_dir.join("configuration.nix");
        let mut argv = vec![
            rebuild_bin.to_owned(),
            "install".to_owned(),
            "--config".to_owned(),
            config_path.to_string_lossy().into_owned(),
        ];
        if !root.is_empty() && root != "/" {
            argv.push("--root".to_owned());
            argv.push(root.to_owned());
        }
        argv.push("--yes".to_owned());
        check_argv_len(&argv)?;
        Ok(argv)
    }

    /// Factory-reset commit argv: a distinct `factory-reset` subcommand with
    /// its own confirmation flag, never the additive `install --yes` path.
    pub fn factory_reset_argv(&self, rebuild_bin: &str) -> Result<Vec<String>, String> {
        let disk = self.active_disk().map(|disk| disk.dev_dir.clone());
        self.factory_reset_argv_for_target(rebuild_bin, "/", disk.as_deref())
    }

    /// Factory-reset argv for a target root and optional whole-disk device.
    pub fn factory_reset_argv_for_target(
        &self,
        rebuild_bin: &str,
        root: &str,
        disk: Option<&str>,
    ) -> Result<Vec<String>, String> {
        if !self.factory_reset_authorized() {
            return Err(
                "factory reset requires explicit destructive confirmation (checkbox and ERASE on gen-0000 re-entry)"
                    .to_owned(),
            );
        }
        let config_path = self.stage_dir.join("configuration.nix");
        let mut argv = vec![
            rebuild_bin.to_owned(),
            "factory-reset".to_owned(),
            "--config".to_owned(),
            config_path.to_string_lossy().into_owned(),
            "--stage-dir".to_owned(),
            self.stage_dir.to_string_lossy().into_owned(),
            "--confirm-reset".to_owned(),
        ];
        if !root.is_empty() && root != "/" {
            argv.push("--root".to_owned());
            argv.push(root.to_owned());
        }
        if let Some(disk) = disk.filter(|disk| !disk.is_empty()) {
            if !self.ephemeral_diskless {
                argv.push("--disk".to_owned());
                argv.push(disk.to_owned());
            }
        }
        check_argv_len(&argv)?;
        Ok(argv)
    }
}

fn check_argv_len(argv: &[String]) -> Result<(), String> {
    for element in argv {
        if element.len() > MAX_SAFE_ARGV_LEN {
            return Err(format!(
                "argv element '{}' is {} bytes; safe cap is {MAX_SAFE_ARGV_LEN}",
                element,
                element.len()
            ));
        }
    }
    Ok(())
}

fn normalize_arch(arch: &str) -> String {
    match arch {
        "amd64" => "x86_64".to_owned(),
        "arm64" => "aarch64".to_owned(),
        other => other.to_owned(),
    }
}

fn default_placement_for_app(
    app: &pkgs::AutoStartAppRecord,
    index: usize,
    total: usize,
) -> StartupPlacement {
    let columns = if total <= 2 { total.max(1) } else { 2 };
    let width = if columns == 1 { 60u8 } else { 42u8 };
    let height = 34u8;
    let col = index % columns;
    let row = index / columns;
    let rows = total.div_ceil(columns).max(1) as i64;
    let available_h = 90i64;
    let height = height.min((available_h / rows).max(8) as u8);
    let gap_x = if columns == 1 { 20u8 } else { 45u8 };
    let x = 4u8.saturating_add((col as u8).saturating_mul(gap_x));
    let x = x.min(100u8.saturating_sub(width));
    let gap_y = 38u8;
    let y = 4u8.saturating_add((row as u8).saturating_mul(gap_y));
    let y = y.min(100u8.saturating_sub(height));
    StartupPlacement::normalized(
        Some(app.id.to_owned()),
        app.command,
        Some(app.display_name.to_owned()),
        0,
        x,
        y,
        width,
        height,
    )
}

fn default_desktop_role() -> DesktopRole {
    let bar = DesktopBarSpec {
        enable: false,
        position: "br".to_owned(),
        separator: " | ".to_owned(),
        width: 0,
        date_format: "%Y-%m-%d %H:%M".to_owned(),
        show_sysstat: true,
        show_swap: true,
    };
    DesktopRole {
        enable: false,
        window_manager: "rio-gpui".to_owned(),
        vdbar_enable: true,
        local_workspaces: 4,
        auto_launch: vec!["acme".to_owned()],
        export_remote_rio: false,
        bar: bar.clone(),
        plumber: DesktopPlumberSpec {
            enable_r9_enroll: true,
            enable: false,
            rules_files: vec!["/sys/lib/plumb/basic".to_owned()],
            extra_rules: Vec::new(),
        },
        fbcons: DesktopFbconsSpec { enable: false, font: None },
        settings: DesktopSettings::default(),
        startup_windows: Vec::new(),
    }
}

fn desktop_leaves(desktop: &DesktopRole) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (path, value) in r9_nixcfg::schema::desktop_customization_leaves(
        &desktop.settings.to_raw(),
    ) {
        out.insert(path, format_nix_value(&value, 0));
    }
    out.insert("enable".to_owned(), format_nix_value(&NixValue::Bool(desktop.enable), 0));
    out.insert(
        "windowManager".to_owned(),
        format_nix_value(&NixValue::Str(desktop.window_manager.clone()), 0),
    );
    out.insert(
        "vdbar.enable".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.vdbar_enable), 0),
    );
    out.insert(
        "vdbar.localWorkspaces".to_owned(),
        format_nix_value(&NixValue::Int(desktop.local_workspaces.into()), 0),
    );
    out.insert(
        "autoLaunch".to_owned(),
        format_nix_value(
            &NixValue::List(desktop.auto_launch.iter().cloned().map(NixValue::Str).collect()),
            0,
        ),
    );
    out.insert(
        "exportRemoteRio".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.export_remote_rio), 0),
    );
    out.insert(
        "bar.enable".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.bar.enable), 0),
    );
    out.insert(
        "bar.position".to_owned(),
        format_nix_value(&NixValue::Str(desktop.bar.position.clone()), 0),
    );
    out.insert(
        "bar.separator".to_owned(),
        format_nix_value(&NixValue::Str(desktop.bar.separator.clone()), 0),
    );
    out.insert(
        "bar.width".to_owned(),
        format_nix_value(&NixValue::Int(desktop.bar.width.into()), 0),
    );
    out.insert(
        "bar.dateFormat".to_owned(),
        format_nix_value(&NixValue::Str(desktop.bar.date_format.clone()), 0),
    );
    out.insert(
        "bar.showSysstat".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.bar.show_sysstat), 0),
    );
    out.insert(
        "bar.showSwap".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.bar.show_swap), 0),
    );
    out.insert(
        "plumber.enable".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.plumber.enable), 0),
    );
    out.insert(
        "plumber.enableR9Enroll".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.plumber.enable_r9_enroll), 0),
    );
    out.insert(
        "plumber.rulesFiles".to_owned(),
        format_nix_value(
            &NixValue::List(desktop.plumber.rules_files.iter().cloned().map(NixValue::Str).collect()),
            0,
        ),
    );
    out.insert(
        "plumber.extraRules".to_owned(),
        format_nix_value(
            &NixValue::List(desktop.plumber.extra_rules.iter().cloned().map(NixValue::Str).collect()),
            0,
        ),
    );
    out.insert(
        "fbcons.enable".to_owned(),
        format_nix_value(&NixValue::Bool(desktop.fbcons.enable), 0),
    );
    out.insert(
        "fbcons.font".to_owned(),
        desktop
            .fbcons
            .font
            .clone()
            .map_or_else(|| "null".to_owned(), |value| format_nix_value(&NixValue::Str(value), 0)),
    );
    if !desktop.startup_windows.is_empty() {
        let windows: Vec<NixValue> = desktop
            .startup_windows
            .iter()
            .map(|window| {
                let geometry = |value: &GeometryValue| match value {
                    GeometryValue::Px(n) => NixValue::Int(*n),
                    GeometryValue::Text(text) => NixValue::Str(text.clone()),
                };
                let mut fields = BTreeMap::new();
                let synthetic = r9_nixcfg::SourceSpan::synthetic("<review>");
                let mut put = |key: &str, value: NixValue| {
                    fields.insert(
                        key.to_owned(),
                        r9_nixcfg::AnnotatedValue { value, span: synthetic.clone() },
                    );
                };
                put("command", NixValue::Str(window.command.clone()));
                put("x", geometry(&window.x));
                put("y", geometry(&window.y));
                put("width", geometry(&window.width));
                put("height", geometry(&window.height));
                put(
                    "label",
                    window.label.clone().map_or(NixValue::Null, NixValue::Str),
                );
                put("workspace", NixValue::Int(window.workspace));
                NixValue::Attrs(fields)
            })
            .collect();
        out.insert("startupWindows".to_owned(), format_nix_value(&NixValue::List(windows), 0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootargs_fossil_root_parses_the_device_and_rejects_other_roots() {
        assert_eq!(
            boot_root_device_from_bootargs("fossil"),
            None
        );
        assert_eq!(
            boot_root_device_from_bootargs("fossil!#S/sdF0/fossil"),
            Some("#S/sdF0/fossil".to_owned())
        );
        assert_eq!(
            boot_root_device_from_bootargs("fossil!#S/sdF0/fossil!#S/sdF0/index"),
            Some("#S/sdF0/fossil".to_owned())
        );
        assert_eq!(boot_root_device_from_bootargs("paqfs"), None);
    }

    #[test]
    fn sas_is_deterministic_and_shaped_as_8_hex_and_4_words() {
        let ca = [0x11u8; 32];
        let x = [0x22u8; 32];
        let ed = [0x33u8; 32];
        let first = compute_sas_fingerprint("acme.r9", &ca, &x, &ed);
        let second = compute_sas_fingerprint("acme.r9", &ca, &x, &ed);
        assert_eq!(first, second);
        assert_eq!(first.hex_code.len(), 9);
        assert_eq!(first.hex_code.matches('-').count(), 1);
        assert!(first.hex_code.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-'));
        assert_eq_four(&first.word_code);
        let other = compute_sas_fingerprint("other.r9", &ca, &x, &ed);
        assert_ne!(first.hex_code, other.hex_code);

        fn assert_eq_four(words: &str) {
            assert_eq!(words.split('-').count(), 4);
        }
    }
}
