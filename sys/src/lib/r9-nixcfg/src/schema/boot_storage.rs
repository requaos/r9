//! Boot, initrd, storage, Venti and Fossil option trees and types.
#![allow(dead_code)]
use std::collections::BTreeMap;

use super::{DefaultRule, LeafType, OptionNode, group, leaf};
use crate::error::NixCfgError;

const BOOT_ROOT: OptionNode = group(&[
    ("method", leaf(LeafType::Enum(&["fossil", "paqfs", "net"]), DefaultRule::BootRootMethod)),
    ("device", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("indexDevice", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("budgetMiB", leaf(LeafType::Int, DefaultRule::Int(64))),
]);

const BOOT_DEBUG: OptionNode = group(&[
    ("smp", leaf(LeafType::Int, DefaultRule::Int(2))),
    ("flags", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("console", leaf(LeafType::Enum(&["uart", "fbcons", "both"]), DefaultRule::Str("uart"))),
    ("aeadLoopback", leaf(LeafType::Bool, DefaultRule::Bool(false))),
]);

const VENTI_BEACON: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("instance", leaf(LeafType::Str, DefaultRule::Str("main"))),
    ("requiredGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("tags", leaf(LeafType::ListOfStr, DefaultRule::List(&["blake3", "zstd"]))),
]);

const FOSSIL_BEACON: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("instance", leaf(LeafType::Str, DefaultRule::Str("main"))),
    ("requiredGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("tags", leaf(LeafType::ListOfStr, DefaultRule::List(&["qtleased", "bulkpage"]))),
]);

pub(super) const VENTI: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!17034"))),
    ("arenas", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("index", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("bloomMiB", leaf(LeafType::Int, DefaultRule::Int(256))),
    (
        "compression",
        leaf(LeafType::Enum(&["zstd:1", "zstd:3", "zstd:9", "none"]), DefaultRule::Str("zstd:3")),
    ),
    ("budgetMiB", leaf(LeafType::Int, DefaultRule::Int(64))),
    ("gcInterval", leaf(LeafType::Str, DefaultRule::Str("24h"))),
    ("trimEnable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("beacon", VENTI_BEACON),
]);

pub(super) const FOSSIL: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("partition", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("ventiTarget", leaf(LeafType::Str, DefaultRule::VentiTarget)),
    ("snapshotInterval", leaf(LeafType::Str, DefaultRule::Str("15m"))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!564"))),
    ("indexPartition", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("budgetMiB", leaf(LeafType::Int, DefaultRule::Int(64))),
    ("rbacPolicy", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("rbacKey", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("ctlPath", leaf(LeafType::Str, DefaultRule::Str("/adm/ctl"))),
    ("beacon", FOSSIL_BEACON),
]);

const BOOT_INITRD: OptionNode = group(&[
    ("profile", leaf(LeafType::Enum(&["local", "net", "install"]), DefaultRule::Str("local"))),
    ("packages", leaf(LeafType::ListOfStr, DefaultRule::InitrdPackages)),
]);

const BOOT_LOADER: OptionNode = group(&[
    ("partition", leaf(LeafType::Str, DefaultRule::Str("/dev/sdC0/9fat"))),
    ("maxGenerations", leaf(LeafType::Int, DefaultRule::Int(10))),
    ("firmware", leaf(LeafType::Enum(&["bios", "uefi", "virt", "opensbi"]), DefaultRule::BootLoaderFirmware)),
]);

const BOOT_NVRAM: OptionNode = group(&[
    ("partition", leaf(LeafType::Str, DefaultRule::Str("/dev/sdC0/r9nvram"))),
    (
        "unlockPolicy",
        leaf(
            LeafType::Enum(&["passphrase", "platform-seed", "ephemeral", "dual-operator"]),
            DefaultRule::UnlockPolicy,
        ),
    ),
]);

const BOOT_SWAP: OptionNode = group(&[
    ("partition", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("ramTierMiB", leaf(LeafType::Int, DefaultRule::Int(64))),
    ("encrypted", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

const BOOT_DISKS: OptionNode =
    group(&[("devices", leaf(LeafType::AttrsOfAttrs, DefaultRule::EmptyAttrs))]);

pub(super) const BOOT: OptionNode = group(&[
    ("initrd", BOOT_INITRD),
    ("loader", BOOT_LOADER),
    ("root", BOOT_ROOT),
    ("kernelParams", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("nvram", BOOT_NVRAM),
    ("swap", BOOT_SWAP),
    ("debug", BOOT_DEBUG),
    ("disks", BOOT_DISKS),
    ("preActivationCommands", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("postBootCommands", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("kernelProfile", leaf(LeafType::Str, DefaultRule::BootKernelProfile)),
    ("service", leaf(LeafType::Enum(&["terminal", "cpu"]), DefaultRule::Str("terminal"))),
]);

/// What `init(8)` boots the node as: `termrc` or `cpurc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootService {
    Terminal,
    Cpu,
}

impl BootService {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Cpu => "cpu",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "terminal" => Some(Self::Terminal),
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }
}

/// The activation's own options (D-15): the two hook phases declared under
/// `boot`, and the two things the host reads from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootActivationSpec {
    /// rc lines run once the root is mounted and the generation is known.
    pub pre_activation_commands: Vec<String>,
    /// rc lines run after the generation's units have started.
    pub post_boot_commands: Vec<String>,
    /// The kernel profile the host builds for this node: an xtask config name.
    pub kernel_profile: String,
    /// What `init(8)` boots the node as.
    pub service: BootService,
}

/// The kernel profile a node gets unless it names one: the base profile of
/// its architecture.
pub(super) fn default_kernel_profile(arch: &str) -> &'static str {
    match super::normalize_arch(arch) {
        Some("aarch64") => "virt",
        Some("riscv64") => "orangepi_rv2",
        _ => "q35",
    }
}

/// A named activation script's name is one path component under the
/// generation's `hooks/` directory, and one word on the console.
pub(super) fn validate_hook_name(name: &str) -> Result<(), NixCfgError> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.';
    if name.is_empty()
        || name.len() > 64
        || name == "."
        || name == ".."
        || !name.bytes().all(plain)
    {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_HOOK_NAME",
            message: format!(
                "system.activationScripts name '{name}' must be 1..=64 chars of [A-Za-z0-9._-], \
                 neither '.' nor '..'"
            ),
        });
    }
    Ok(())
}

/// An entry of `system.activationContinueOnError` names a hook this
/// configuration has: one of the two list phases (when it has lines), or
/// `system.activationScripts/<name>` (when `name` is one of its scripts).
pub(super) fn validate_hook_reference(
    reference: &str,
    has_pre_activation: bool,
    has_post_boot: bool,
    scripts: &BTreeMap<String, String>,
) -> Result<(), NixCfgError> {
    let known = match reference {
        "boot.preActivationCommands" => has_pre_activation,
        "boot.postBootCommands" => has_post_boot,
        other => other
            .strip_prefix("system.activationScripts/")
            .is_some_and(|name| scripts.contains_key(name)),
    };
    if !known {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_HOOK_REFERENCE",
            message: format!(
                "system.activationContinueOnError entry '{reference}' names no hook of this \
                 configuration (boot.preActivationCommands, boot.postBootCommands or \
                 system.activationScripts/<name>)"
            ),
        });
    }
    Ok(())
}

pub(super) fn default_boot_root_method(fossil_enabled: bool) -> &'static str {
    if fossil_enabled { "fossil" } else { "paqfs" }
}

pub(super) fn default_boot_root_method_for(
    fossil_enabled: bool,
    fossil_has_partition: bool,
) -> &'static str {
    if fossil_enabled && fossil_has_partition { "fossil" } else { "paqfs" }
}

pub(super) fn default_loader_firmware(arch: &str) -> &'static str {
    match super::normalize_arch(arch) {
        Some("aarch64") => "virt",
        Some("riscv64") => "opensbi",
        _ => "uefi",
    }
}

pub(super) fn validate_boot_root(
    method: &str,
    device: Option<&str>,
    fossil_partition: Option<&str>,
) -> Result<(), NixCfgError> {
    if method == "fossil" && device.is_none() && fossil_partition.is_none() {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_BOOT_ROOT_DEVICE_REQUIRED",
            message: "boot.root.method == \"fossil\" requires boot.root.device or services.fossil.partition"
                .to_owned(),
        });
    }
    Ok(())
}

pub(super) fn validate_boot_debug_smp(smp: i64) -> Result<(), NixCfgError> {
    if !(1..=64).contains(&smp) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_BOOT_SMP_RANGE",
            message: format!("boot.debug.smp {smp} must be in 1..=64"),
        });
    }
    Ok(())
}

pub(super) fn validate_venti_budget_mib(budget_mib: i64) -> Result<(), NixCfgError> {
    if budget_mib < 36 {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_VENTI_BUDGET_MIN",
            message: format!("services.venti.budgetMiB {budget_mib} must be >= 36"),
        });
    }
    Ok(())
}

pub(super) fn validate_fossil_storage(
    budget_mib: i64,
    rbac_policy: Option<&str>,
    rbac_key: Option<&str>,
    ctl_path: &str,
) -> Result<(), NixCfgError> {
    if budget_mib < 36 {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_FOSSIL_BUDGET_MIN",
            message: format!("services.fossil.budgetMiB {budget_mib} must be >= 36"),
        });
    }
    let rbac_ok = match (rbac_policy, rbac_key) {
        (None, None) => true,
        (Some(policy), Some(key)) => policy.starts_with('/') && key.starts_with('/'),
        (Some(_), None) => false,
        (None, Some(key)) => key.starts_with('/'),
    };
    if !rbac_ok || !ctl_path.starts_with('/') {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_FOSSIL_RBAC_KEY_REQUIRED",
            message: "services.fossil RBAC paths (rbacPolicy, rbacKey, ctlPath) must be absolute and rbacPolicy requires rbacKey".to_owned(),
        });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlockPolicy {
    Passphrase,
    PlatformSeed,
    Ephemeral,
    DualOperator,
}

impl UnlockPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passphrase => "passphrase",
            Self::PlatformSeed => "platform-seed",
            Self::Ephemeral => "ephemeral",
            Self::DualOperator => "dual-operator",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitrdProfile {
    Local,
    Net,
    Install,
}

impl InitrdProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Net => "net",
            Self::Install => "install",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "local" => Some(Self::Local),
            "net" => Some(Self::Net),
            "install" => Some(Self::Install),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootInitrdSpec {
    pub profile: InitrdProfile,
    pub packages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootLoaderSpec {
    pub partition: String,
    pub max_generations: u32,
    pub firmware: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootRootSpec {
    pub method: String,
    pub device: Option<String>,
    pub index_device: Option<String>,
    pub budget_mib: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootSwapSpec {
    pub partition: Option<String>,
    pub ram_tier_mib: u32,
    pub encrypted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootDebugSpec {
    pub smp: u32,
    pub flags: Vec<String>,
    pub console: String,
    pub aead_loopback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskPartitionSpec {
    pub start_byte: u64,
    pub size_bytes: u64,
}

pub type BootDisksSpec = BTreeMap<String, BTreeMap<String, DiskPartitionSpec>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VentiRole {
    pub enable: bool,
    pub listen_addr: String,
    pub arenas: Vec<String>,
    pub index: Vec<String>,
    pub bloom_mib: u32,
    pub compression: String,
    pub budget_mib: u32,
    pub gc_interval: String,
    pub trim_enable: bool,
    pub beacon_enable: bool,
    pub beacon_instance: String,
    pub beacon_required_groups: Vec<String>,
    pub beacon_tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FossilRole {
    pub enable: bool,
    pub partition: Option<String>,
    pub venti_target: String,
    pub snapshot_interval: String,
    pub listen_addr: String,
    pub index_partition: Option<String>,
    pub budget_mib: u32,
    pub rbac_policy: Option<String>,
    pub rbac_key: Option<String>,
    pub ctl_path: String,
    pub beacon_enable: bool,
    pub beacon_instance: String,
    pub beacon_required_groups: Vec<String>,
    pub beacon_tags: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::NixCfgError;
    use crate::imports::StdFsLoader;
    use crate::merge::ModuleFixpoint;
    use crate::schema::{DefaultRule, LeafType, default_rule, leaf_type, lookup};
    use crate::value::NixValue;
    use std::path::Path;

    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|segment| (*segment).to_owned()).collect()
    }

    fn eval_fixture(name: &str, arch: &str) -> NixValue {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root");
        let fixture = root.join("gates/nixcfg/fixtures").join(name);
        let loader = StdFsLoader;
        let mut fixpoint =
            ModuleFixpoint::load_closure(&loader, fixture.to_str().expect("fixture path"), arch)
                .expect("load fixture closure");
        fixpoint.evaluate_all().expect("evaluate fixture")
    }

    fn at<'a>(root: &'a NixValue, segments: &[&str]) -> &'a NixValue {
        let mut value = root;
        for segment in segments {
            let NixValue::Attrs(map) = value else {
                panic!("expected attrset before '{segment}'");
            };
            value = &map.get(*segment).unwrap_or_else(|| panic!("missing '{segment}'")).value;
        }
        value
    }

    fn str_at<'a>(root: &'a NixValue, segments: &[&str]) -> &'a str {
        match at(root, segments) {
            NixValue::Str(value) => value,
            other => panic!("expected string at '{segments:?}', got {other:?}"),
        }
    }

    fn opt_str_at<'a>(root: &'a NixValue, segments: &[&str]) -> Option<&'a str> {
        match at(root, segments) {
            NixValue::Null => None,
            NixValue::Str(value) => Some(value),
            other => panic!("expected null or string at '{segments:?}', got {other:?}"),
        }
    }

    fn int_at(root: &NixValue, segments: &[&str]) -> i64 {
        match at(root, segments) {
            NixValue::Int(value) => *value,
            other => panic!("expected int at '{segments:?}', got {other:?}"),
        }
    }

    fn expect_code(err: NixCfgError, code: &'static str) {
        match err {
            NixCfgError::SchemaInvariant { code: actual, .. } => assert_eq!(actual, code),
            other => panic!("expected [{code}], got {other:?}"),
        }
    }

    #[test]
    fn boot_root_firmware_swap_debug_options_are_declared() {
        let root = path(&["boot", "root"]);
        assert!(lookup(&root).is_some());
        assert_eq!(
            leaf_type(&path(&["boot", "root", "method"])),
            Some(LeafType::Enum(&["fossil", "paqfs", "net"]))
        );
        assert_eq!(
            default_rule(&path(&["boot", "root", "method"])),
            Some(DefaultRule::BootRootMethod)
        );
        assert_eq!(leaf_type(&path(&["boot", "root", "device"])), Some(LeafType::NullOrStr));
        assert_eq!(default_rule(&path(&["boot", "root", "device"])), Some(DefaultRule::Null));
        assert_eq!(leaf_type(&path(&["boot", "root", "indexDevice"])), Some(LeafType::NullOrStr));
        assert_eq!(leaf_type(&path(&["boot", "root", "budgetMiB"])), Some(LeafType::Int));
        assert_eq!(default_rule(&path(&["boot", "root", "budgetMiB"])), Some(DefaultRule::Int(64)));
        assert_eq!(
            leaf_type(&path(&["boot", "loader", "firmware"])),
            Some(LeafType::Enum(&["bios", "uefi", "virt", "opensbi"]))
        );
        assert_eq!(
            default_rule(&path(&["boot", "loader", "firmware"])),
            Some(DefaultRule::BootLoaderFirmware)
        );
        assert_eq!(
            default_rule(&path(&["boot", "swap", "ramTierMiB"])),
            Some(DefaultRule::Int(64))
        );
        assert_eq!(
            default_rule(&path(&["boot", "swap", "encrypted"])),
            Some(DefaultRule::Bool(true))
        );
        assert_eq!(default_rule(&path(&["boot", "debug", "smp"])), Some(DefaultRule::Int(2)));
        assert_eq!(default_rule(&path(&["boot", "debug", "flags"])), Some(DefaultRule::List(&[])));
        assert_eq!(
            leaf_type(&path(&["boot", "debug", "console"])),
            Some(LeafType::Enum(&["uart", "fbcons", "both"]))
        );
        assert_eq!(
            default_rule(&path(&["boot", "debug", "aeadLoopback"])),
            Some(DefaultRule::Bool(false))
        );
    }

    #[test]
    fn venti_and_fossil_storage_parity_options_are_declared() {
        assert_eq!(
            default_rule(&path(&["services", "venti", "budgetMiB"])),
            Some(DefaultRule::Int(64))
        );
        assert_eq!(
            default_rule(&path(&["services", "venti", "gcInterval"])),
            Some(DefaultRule::Str("24h"))
        );
        assert_eq!(
            default_rule(&path(&["services", "venti", "trimEnable"])),
            Some(DefaultRule::Bool(true))
        );
        assert_eq!(
            leaf_type(&path(&["services", "fossil", "indexPartition"])),
            Some(LeafType::NullOrStr)
        );
        assert_eq!(
            default_rule(&path(&["services", "fossil", "budgetMiB"])),
            Some(DefaultRule::Int(64))
        );
        assert_eq!(
            default_rule(&path(&["services", "fossil", "rbacPolicy"])),
            Some(DefaultRule::Null)
        );
        assert_eq!(
            default_rule(&path(&["services", "fossil", "rbacKey"])),
            Some(DefaultRule::Null)
        );
        assert_eq!(
            default_rule(&path(&["services", "fossil", "ctlPath"])),
            Some(DefaultRule::Str("/adm/ctl"))
        );
    }

    #[test]
    fn dynamic_boot_defaults_follow_spec() {
        assert_eq!(default_boot_root_method(true), "fossil");
        assert_eq!(default_boot_root_method(false), "paqfs");
        assert_eq!(default_loader_firmware("aarch64"), "virt");
        assert_eq!(default_loader_firmware("arm64"), "virt");
        assert_eq!(default_loader_firmware("x86_64"), "uefi");
        assert_eq!(default_loader_firmware("amd64"), "uefi");
        assert_eq!(default_loader_firmware("riscv64"), "opensbi");
    }

    #[test]
    fn boot_storage_validation_codes_are_reported() {
        expect_code(
            validate_boot_root("fossil", None, None).unwrap_err(),
            "E_BOOT_ROOT_DEVICE_REQUIRED",
        );
        assert!(validate_boot_root("fossil", Some("#S/sdF0/data"), None).is_ok());
        assert!(validate_boot_root("fossil", None, Some("/dev/sdF0/data")).is_ok());
        assert!(validate_boot_root("paqfs", None, None).is_ok());
        assert!(validate_boot_debug_smp(1).is_ok());
        assert!(validate_boot_debug_smp(64).is_ok());
        expect_code(validate_boot_debug_smp(65).unwrap_err(), "E_BOOT_SMP_RANGE");
        expect_code(validate_boot_debug_smp(0).unwrap_err(), "E_BOOT_SMP_RANGE");
        assert!(validate_venti_budget_mib(36).is_ok());
        expect_code(validate_venti_budget_mib(35).unwrap_err(), "E_VENTI_BUDGET_MIN");
        assert!(validate_fossil_storage(36, None, None, "/adm/ctl").is_ok());
        expect_code(
            validate_fossil_storage(35, None, None, "/adm/ctl").unwrap_err(),
            "E_FOSSIL_BUDGET_MIN",
        );
        expect_code(
            validate_fossil_storage(64, Some("/adm/policy"), None, "/adm/ctl").unwrap_err(),
            "E_FOSSIL_RBAC_KEY_REQUIRED",
        );
        expect_code(
            validate_fossil_storage(64, Some("adm/policy"), Some("/adm/key"), "/adm/ctl")
                .unwrap_err(),
            "E_FOSSIL_RBAC_KEY_REQUIRED",
        );
        expect_code(
            validate_fossil_storage(64, None, Some("adm/key"), "/adm/ctl").unwrap_err(),
            "E_FOSSIL_RBAC_KEY_REQUIRED",
        );
        expect_code(
            validate_fossil_storage(64, None, None, "adm/ctl").unwrap_err(),
            "E_FOSSIL_RBAC_KEY_REQUIRED",
        );
        assert!(
            validate_fossil_storage(64, Some("/adm/policy"), Some("/adm/key"), "/adm/ctl").is_ok()
        );
    }

    #[test]
    fn fixtures_match_boot_storage_validators() {
        let valid = eval_fixture("valid-boot-storage-full.nix", "x86_64");
        validate_boot_root(
            str_at(&valid, &["boot", "root", "method"]),
            opt_str_at(&valid, &["boot", "root", "device"]),
            opt_str_at(&valid, &["services", "fossil", "partition"]),
        )
        .expect("valid boot root");
        validate_boot_debug_smp(int_at(&valid, &["boot", "debug", "smp"])).expect("valid smp");
        validate_venti_budget_mib(int_at(&valid, &["services", "venti", "budgetMiB"]))
            .expect("valid venti budget");
        validate_fossil_storage(
            int_at(&valid, &["services", "fossil", "budgetMiB"]),
            opt_str_at(&valid, &["services", "fossil", "rbacPolicy"]),
            opt_str_at(&valid, &["services", "fossil", "rbacKey"]),
            str_at(&valid, &["services", "fossil", "ctlPath"]),
        )
        .expect("valid fossil storage");

        let missing = eval_fixture("invalid-boot-root-missing-dev.nix", "x86_64");
        expect_code(
            validate_boot_root(
                str_at(&missing, &["boot", "root", "method"]),
                opt_str_at(&missing, &["boot", "root", "device"]),
                opt_str_at(&missing, &["services", "fossil", "partition"]),
            )
            .unwrap_err(),
            "E_BOOT_ROOT_DEVICE_REQUIRED",
        );

        let low = eval_fixture("invalid-venti-budget-low.nix", "aarch64");
        expect_code(
            validate_venti_budget_mib(int_at(&low, &["services", "venti", "budgetMiB"]))
                .unwrap_err(),
            "E_VENTI_BUDGET_MIN",
        );
    }
}
