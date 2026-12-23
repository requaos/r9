#![forbid(unsafe_code)]

//! Pure `WizardCore` state machine for the Plan r9 installer.
//!
//! The core performs no I/O except when explicitly asked to stage files: it
//! plans partitions, synthesizes `hardware.nix` and `configuration.nix`,
//! validates them through `r9-nixcfg`, and produces the argv that installs the
//! result.  Both frontends (the `/dev/cons` TUI and the graphical stub) drive
//! this same state machine.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crypto::mac::Blake3;
use r9_nixcfg::schema::{
    Arch, AudioMuxSpec, AudioRole, AuthorityMode, AuthoritySpec, BootDebugSpec, BootLoaderSpec,
    BootRootSpec, BootSwapSpec, ChatSpec, CpuRole, CrlsyncSpec, DesktopBarSpec, DesktopFbconsSpec,
    DesktopPlumberSpec, DesktopRole, DiscoverSpec, DmzRoles, EnrollsrvSpec, EnrollmentMethod,
    FactotumSpec, FactotumVaultVersion, FossilRole, Gfx05Spec, GitSpec, GpuRole, JoinSpec, MigrationMode,
    MigrationSpec, NodeSpec, ProgramsSpec, R9SlRole, RbacSpec, RcSpec, RoadsSpec, SecuritySpec,
    ServiceRoles, StarshipSpec, ToolchainSpec, UnlockPolicy, UpasImapSpec, UpasSpec, UsersSpec,
    VentiRole, WebfsSpec,
};
use r9_nixcfg::{
    EvaluatedGeneration, MemoryLoader, NixValue, StdFsLoader, emit_configuration_nix,
    evaluate_node_config, patch_nix_attr_lossless,
};

pub const DEFAULT_STAGE_DIR: &str = "/tmp/inst-stage";
pub const STATE_VERSION: &str = "2026.12";
pub const ALIGN_8K: u64 = 8192;
pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
/// Plan r9's safe ceiling for one `exec` argv element.
pub const MAX_SAFE_ARGV_LEN: usize = 96;

/// The 32-word phonetic table (5 bits per word) used for the 4-word SAS.
pub const SAS_WORDS: [&str; 32] = [
    "ACME", "ARENA", "ATLAS", "BEACON", "BLAKE", "CAP", "CERT", "CHORD", "EPOCH", "FACT", "FID",
    "FOSSIL", "GLENDA", "GPU", "LEASE", "MESH", "MOUNT", "NOISE", "NVRAM", "PIPE", "PLUMB",
    "QUARTZ", "RIO", "ROAR", "RUNE", "SCORE", "SLAB", "SNARF", "STREAM", "VAULT", "VENTI", "VENUS",
];

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WizardStep {
    Topology,
    Identity,
    Roles,
    Storage,
    Review,
    Commit,
}

impl WizardStep {
    pub const ALL: [WizardStep; 6] = [
        WizardStep::Topology,
        WizardStep::Identity,
        WizardStep::Roles,
        WizardStep::Storage,
        WizardStep::Review,
        WizardStep::Commit,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Topology => "1. Topology",
            Self::Identity => "2. Identity & Trust",
            Self::Roles => "3. Service Roles",
            Self::Storage => "4. Storage Layout",
            Self::Review => "5. Review .nix",
            Self::Commit => "6. Commit & Install",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Topology => Self::Identity,
            Self::Identity => Self::Roles,
            Self::Roles => Self::Storage,
            Self::Storage => Self::Review,
            Self::Review => Self::Commit,
            Self::Commit => Self::Commit,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Topology | Self::Identity => Self::Topology,
            Self::Roles => Self::Identity,
            Self::Storage => Self::Roles,
            Self::Review => Self::Storage,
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
            arch: if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" }.to_owned(),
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
            if text.contains("arm64") || text.contains("aarch64") {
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
    for index in 0..8 {
        let name = format!("ether{index}");
        if let Ok(mac) = fs::read_to_string(format!("/net/{name}/addr")) {
            inventory.nics.push(ProbedNic { name, mac: mac.trim().to_owned(), link_up: true });
        }
    }
    inventory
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
    pub selected_disk_idx: Option<usize>,
    pub ephemeral_diskless: bool,
    pub fossil_root_device: Option<String>,
    pub hardware_nix_buf: String,
    pub config_nix_buf: String,
    pub user_customized_nix: bool,
    pub last_validation: Result<String, String>,
    pub last_error: Option<String>,
}

impl WizardCore {
    pub fn new(hw: HardwareInventory, stage_dir: impl Into<PathBuf>) -> Self {
        let selected = if hw.disks.is_empty() { None } else { Some(0) };
        let mut core = Self {
            step: WizardStep::Topology,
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
            selected_disk_idx: selected,
            ephemeral_diskless: selected.is_none(),
            fossil_root_device: None,
            hardware_nix_buf: String::new(),
            config_nix_buf: String::new(),
            user_customized_nix: false,
            last_validation: Err("not yet evaluated".to_owned()),
            last_error: None,
        };
        core.apply_topology_preset(TopologyChoice::StandaloneFullNode);
        core
    }

    pub fn title(&self) -> String {
        format!(
            "Plan r9 installer [{}] step {}/6: {}",
            self.hw.arch,
            WizardStep::ALL.iter().position(|step| *step == self.step).unwrap_or(0) + 1,
            self.step.title()
        )
    }

    pub fn apply_topology_preset(&mut self, choice: TopologyChoice) {
        self.topology = choice;
        match choice {
            TopologyChoice::CompanySeedDa => {
                self.sysname = "da01".to_owned();
                self.domain = "acme.r9".to_owned();
                self.unlock_policy = UnlockPolicy::DualOperator;
                self.ephemeral_diskless = false;
                self.roles = RoleToggles::default();
            }
            TopologyChoice::StandaloneFullNode => {
                self.sysname = "desk".to_owned();
                self.domain = "glenda.r9".to_owned();
                self.unlock_policy = UnlockPolicy::Passphrase;
                self.ephemeral_diskless = self.selected_disk_idx.is_none();
                self.roles = RoleToggles {
                    venti: !self.ephemeral_diskless,
                    fossil: !self.ephemeral_diskless,
                    cpu: true,
                    gpu: self.hw.has_venus_gpu,
                    desktop: self.hw.has_venus_gpu || self.hw.has_draw,
                    audio_export: self.hw.has_audio,
                    ..RoleToggles::default()
                };
            }
            TopologyChoice::JoinExistingDomain => {
                self.sysname = "node01".to_owned();
                self.domain = "acme.r9".to_owned();
                self.unlock_policy = UnlockPolicy::PlatformSeed;
                self.roles = RoleToggles {
                    venti: false,
                    fossil: false,
                    cpu: true,
                    gpu: self.hw.has_venus_gpu,
                    desktop: false,
                    ..RoleToggles::default()
                };
            }
        }
        if self.root_ca_pub_hex.is_none() {
            self.root_ca_pub_hex = Some("0".repeat(64));
        }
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
            Some(disk) => plan_disk_partitions(disk, self.roles.venti, self.roles.fossil),
            None => Vec::new(),
        }
    }

    pub fn role_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.roles.fossil && !self.roles.venti {
            warnings.push(
                "services.fossil without local services.venti trusts the mesh venti target"
                    .to_owned(),
            );
        }
        if self.roles.r9sl && !self.hw.has_vmm {
            warnings.push("services.r9sl needs /dev/vm (#V) on this CPU".to_owned());
        }
        if (self.roles.gpu || self.roles.desktop) && !self.hw.has_venus_gpu && !self.hw.has_draw {
            warnings.push("gpu/desktop selected without #G or /dev/draw".to_owned());
        }
        if self.ephemeral_diskless && (self.roles.venti || self.roles.fossil) {
            warnings.push("diskless ram-ephemeral mode cannot host venti/fossil".to_owned());
        }
        warnings
    }

    pub fn build_draft_spec(&self) -> NodeSpec {
        let dev_base = self.active_disk().map(|disk| disk.dev_dir.as_str()).unwrap_or("/dev/sdC0");
        let join = self.topology == TopologyChoice::JoinExistingDomain;
        let enroll = self.roles.dmz_enroll;
        let authority_mode = if enroll {
            AuthorityMode::SubordinateEnroll
        } else if self.topology == TopologyChoice::CompanySeedDa {
            AuthorityMode::CompanySeed
        } else {
            AuthorityMode::Standalone
        };
        let nvram_partition = if self.ephemeral_diskless {
            "ram-ephemeral".to_owned()
        } else {
            format!("{dev_base}/r9nvram")
        };
        let whole_disk_fossil = self.fossil_root_device.is_some();
        let venti = self.roles.venti && !self.ephemeral_diskless;
        let fossil = self.roles.fossil && !self.ephemeral_diskless;
        let cpu = self.roles.cpu && !whole_disk_fossil;
        let discover_enable = !whole_disk_fossil;
        let crlsync_enable = join && !whole_disk_fossil;
        let auto_upgrade = join && !whole_disk_fossil;
        let git_enable = !whole_disk_fossil;
        let draft_arch = Arch::parse(&self.hw.arch).unwrap_or(Arch::X86_64);
        let audio_enable = self.roles.desktop || self.roles.audio_export;
        let role_selection = r9_nixcfg::pkgs::RoleAutoWire {
            cpu,
            cpu_migration: cpu,
            gpu_infer: self.roles.gpu && !self.roles.desktop,
            venti,
            fossil,
            desktop: self.roles.desktop,
            desktop_plumber: self.roles.desktop,
            roads: false,
            enrollsrv: self.roles.dmz_enroll,
            crlsync: crlsync_enable,
            webfs: self.roles.desktop,
            upas: false,
            desktop_bar: false,
            desktop_fbcons: false,
            audio_mux: audio_enable,
            chat: false,
            r9sl: self.roles.r9sl,
            cc_agent_always: false,
            auto_upgrade,
            git: git_enable,
            starship: false,
            gfx05: false,
            user_packages: Vec::new(),
        };
        let mut system_packages: Vec<String> =
            r9_nixcfg::pkgs::BASE_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()).collect();
        system_packages.extend(r9_nixcfg::pkgs::role_system_packages(&role_selection));
        system_packages.sort();
        system_packages.dedup();

        let default_platform = match draft_arch {
            Arch::Aarch64 => "virt",
            Arch::X86_64 => "q35",
        };
        NodeSpec {
            state_version: STATE_VERSION.to_owned(),
            arch: draft_arch,
            hardware: r9_nixcfg::schema::HardwareSpec {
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
            unlock_policy: self.unlock_policy,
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
                },
            },
            boot_root: BootRootSpec {
                method: if fossil || whole_disk_fossil {
                    "fossil".to_owned()
                } else {
                    "paqfs".to_owned()
                },
                device: self.fossil_root_device.clone(),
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
                packages: vec![
                    "bind".to_owned(),
                    "boot".to_owned(),
                    "cat".to_owned(),
                    "fossilsrv".to_owned(),
                    "mount".to_owned(),
                    "paqfs".to_owned(),
                    "rc".to_owned(),
                ],
            },
            environment: r9_nixcfg::schema::EnvironmentSpec {
                system_packages,
                source_trees: if self.roles.desktop {
                    vec!["r9-fonts".to_owned()]
                } else {
                    Vec::new()
                },
                variables: if whole_disk_fossil {
                    BTreeMap::from([("PATH".to_owned(), "/bin".to_owned())])
                } else {
                    BTreeMap::new()
                },
                namespace_extra_binds: Vec::new(),
            },
            pkg_index: None,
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
                root_ca_pub: if join { None } else { self.root_ca_pub_hex.clone() },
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
                groups: BTreeMap::new(),
                attenuated_groups: if enroll { vec!["members".to_owned()] } else { Vec::new() },
            },
            join: JoinSpec {
                enable: join,
                authority_endpoints: self.join_endpoints.clone(),
                root_ca_pub: if join {
                    Some(self.root_ca_pub_hex.clone().unwrap_or_else(|| "0".repeat(64)))
                } else {
                    None
                },
                enrollment_method: self.join_method,
                token_file: if join && self.join_method == EnrollmentMethod::TokenFile {
                    Some(format!("{}/bootstrap.r9tok", self.stage_dir.display()))
                } else {
                    None
                },
                bundle_file: if join && self.join_method == EnrollmentMethod::OfflineBundle {
                    Some(format!("{}/approved.r9join", self.stage_dir.display()))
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
            security: SecuritySpec {
                factotum: FactotumSpec {
                    vault_path: None,
                    vault_version: FactotumVaultVersion::V2,
                    noise_ik_v2_enable: true,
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
                    enable: false,
                    rustc_backend: "cranelift".to_owned(),
                    clang_enable: false,
                    apex_sysroot: "/sys/lib/apex".to_owned(),
                    vendor_dir: "/sys/src/r9/vendor".to_owned(),
                    pipe_proc_macros: true,
                },
                rc: RcSpec::default(),
                starship: StarshipSpec::default(),
                gfx05: Gfx05Spec::default(),
            },
            users: UsersSpec { principals: BTreeMap::new(), users: BTreeMap::new() },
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
                    migration_enable: cpu,
                    migration: MigrationSpec {
                        enable: cpu,
                        max_concurrent_in: 4,
                        listen_addr: "0.0.0.0:17039".to_owned(),
                        mode: MigrationMode::Live,
                        max_pre_copy_rounds: 8,
                        stop_and_copy_threshold_pages: 256,
                        cutover_deadline_ms: 2000,
                        allow_v3_principal: true,
                        evacuate_on_drain: true,
                    },
                },
                gpu: GpuRole {
                    enable: self.roles.gpu,
                    devices: vec![0],
                    headless: !self.roles.desktop,
                    required_groups: vec!["gpu".to_owned()],
                    infer_daemon: self.roles.gpu && !self.roles.desktop,
                },
                desktop: DesktopRole {
                    enable: self.roles.desktop,
                    window_manager: "rio-gpui".to_owned(),
                    vdbar_enable: true,
                    local_workspaces: 4,
                    auto_launch: vec!["acme".to_owned()],
                    startup_windows: Vec::new(),
                    export_remote_rio: false,
                    bar: DesktopBarSpec {
                        enable: false,
                        position: "br".to_owned(),
                        separator: " | ".to_owned(),
                        width: 0,
                        date_format: "%Y-%m-%d %H:%M".to_owned(),
                        show_sysstat: true,
                        show_swap: true,
                    },
                    plumber: DesktopPlumberSpec {
                        enable_r9_enroll: true,
                        enable: self.roles.desktop,
                        rules_files: vec!["/sys/lib/plumb/basic".to_owned()],
                        extra_rules: Vec::new(),
                    },
                    fbcons: DesktopFbconsSpec { enable: false, font: None },
                    settings: r9_nixcfg::r9_desktop_config::DesktopSettings::default(),
                },
                audio: AudioRole {
                    enable: audio_enable,
                    export_sink: self.roles.audio_export,
                    instance: self.sysname.clone(),
                    hw_delay_ms: 12,
                    mux: AudioMuxSpec {
                        enable: audio_enable,
                        sample_rate: 48000,
                        channels: 2,
                        buffer_ms: 20,
                    },
                },
                r9sl: R9SlRole {
                    enable: self.roles.r9sl,
                    vcpus: 4,
                    memory_mib: 4096,
                    kernel: match draft_arch {
                        Arch::Aarch64 => "/boot/linux/Image".to_owned(),
                        Arch::X86_64 => "/boot/linux/bzImage".to_owned(),
                    },
                    initramfs: "/boot/linux/initramfs-waybridge.cpio.zst".to_owned(),
                    shared_mounts: BTreeMap::from([("r9host".to_owned(), "/usr".to_owned())]),
                    seamless_wayland: true,
                },
                dmz: DmzRoles {
                    web_enable: self.roles.dmz_web,
                    enroll_enable: self.roles.dmz_enroll,
                    edge_enable: self.roles.dmz_edge,
                },
                roads: RoadsSpec {
                    enable: false,
                    listen_addr: "tcp!*!17044".to_owned(),
                    issuer_url: None,
                    store_path: "/cfg/r9/roads".to_owned(),
                    crl_publish_interval_sec: 300,
                },
                enrollsrv: EnrollsrvSpec {
                    enable: self.roles.dmz_enroll,
                    listen_addr: "tcp!*!17038".to_owned(),
                    ticket_store_path: "/cfg/r9/enroll/tickets".to_owned(),
                    cert_ttl_hours: 720,
                    offline_v2_enable: true,
                },
                crlsync: CrlsyncSpec {
                    enable: crlsync_enable,
                    poll_interval_sec: 60,
                    key_file: None,
                    sources: Vec::new(),
                    target_path: "/cfg/r9/revoked.roar".to_owned(),
                },
                webfs: WebfsSpec {
                    enable: self.roles.desktop,
                    mount_point: "/mnt/web".to_owned(),
                    srv_name: Some("webfs".to_owned()),
                    user_agent: "r9-webfs/1.0".to_owned(),
                    timeout_ms: 30000,
                    max_redirects: 10,
                },
                upas: UpasSpec {
                    enable: false,
                    maildir: "/mail/box".to_owned(),
                    face_dict: "/lib/face/.dict".to_owned(),
                    imap: UpasImapSpec {
                        enable: false,
                        listen_addr: "tcp!*!143".to_owned(),
                    },
                    smtp_enable: false,
                },
                chat: ChatSpec { enable: false, srv_name: "chat".to_owned() },
                cc_agent: "auto".to_owned(),
            },
        }
    }

    /// Regenerates `hardware.nix` and emits or losslessly patches
    /// `configuration.nix`, then validates both through `r9-nixcfg`.
    pub fn regenerate_or_patch_nix(&mut self) {
        let partitions = self.planned_partitions();
        self.hardware_nix_buf = emit_hardware_nix(
            &self.hw,
            self.active_disk(),
            &partitions,
            self.ephemeral_diskless,
        );

        let draft = self.build_draft_spec();
        if !self.user_customized_nix || self.config_nix_buf.is_empty() {
            self.config_nix_buf = emit_configuration_nix(&draft);
        } else {
            let patches: [(&[&str], NixValue); 10] = [
                (&["networking", "sysname"], NixValue::Str(self.sysname.clone())),
                (&["networking", "domain"], NixValue::Str(self.domain.clone())),
                (&["boot", "nvram", "partition"], NixValue::Str(draft.nvram_partition.clone())),
                (&["services", "venti", "enable"], NixValue::Bool(draft.services.venti.enable)),
                (&["services", "fossil", "enable"], NixValue::Bool(draft.services.fossil.enable)),
                (&["services", "cpu", "enable"], NixValue::Bool(self.roles.cpu)),
                (&["services", "gpu", "enable"], NixValue::Bool(self.roles.gpu)),
                (&["services", "desktop", "enable"], NixValue::Bool(self.roles.desktop)),
                (&["services", "audio", "enable"], NixValue::Bool(draft.services.audio.enable)),
                (&["services", "r9sl", "enable"], NixValue::Bool(self.roles.r9sl)),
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

    /// The install argv.  Every element must obey the 96-byte `exec` ceiling.
    pub fn install_argv(&self, rebuild_bin: &str) -> Result<Vec<String>, String> {
        self.install_argv_for_root(rebuild_bin, "/")
    }

    /// The install argv targeting `root` (omitting `--root` for `/`).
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
        for element in &argv {
            if element.len() > MAX_SAFE_ARGV_LEN {
                return Err(format!(
                    "argv element '{}' is {} bytes; safe cap is {MAX_SAFE_ARGV_LEN}",
                    element,
                    element.len()
                ));
            }
        }
        Ok(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(first.word_code.split('-').count(), 4);
        let other = compute_sas_fingerprint("other.r9", &ca, &x, &ed);
        assert_ne!(first.hex_code, other.hex_code);
    }
}
