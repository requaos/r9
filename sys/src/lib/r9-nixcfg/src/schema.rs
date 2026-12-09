//! The Plan r9 option tree, evaluator-visible defaults, and typed
//! `NodeSpec` validation.
//!
//! The tree is shared by the demand-driven fixpoint (which must answer
//! `config.services.gpu.headless` even when no module defines it) and the
//! typed projection/canonical JSON in the second half of this file.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::error::{NixCfgError, SourceSpan};
use crate::eval::{EvalBudget, FixpointInterface, force_value};
use crate::value::{AnnotatedValue, NixValue};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeafType {
    Bool,
    Int,
    Str,
    NullOrStr,
    Enum(&'static [&'static str]),
    ListOfStr,
    ListOfInt,
    Attrs,
    AttrsOfStr,
    AttrsOfInt,
    AttrsOfAttrs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultRule {
    None,
    Bool(bool),
    Int(i64),
    Str(&'static str),
    Null,
    List(&'static [&'static str]),
    IntList(&'static [i64]),
    EmptyAttrs,
    GroupsDefault,
    SharedMountsDefault,
    Arch,
    AuthoritySigningKid,
    UnlockPolicy,
    VentiTarget,
    GpuHeadless,
    AudioEnable,
    AudioInstance,
    R9slKernel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    Group,
    Leaf(LeafType),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionNode {
    pub kind: OptionKind,
    pub default: DefaultRule,
    pub children: &'static [(&'static str, OptionNode)],
}

const fn leaf(kind: LeafType, default: DefaultRule) -> OptionNode {
    OptionNode { kind: OptionKind::Leaf(kind), default, children: &[] }
}

const fn group(children: &'static [(&'static str, OptionNode)]) -> OptionNode {
    OptionNode { kind: OptionKind::Group, default: DefaultRule::None, children }
}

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

const VENTI: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!17034"))),
    ("arenas", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("index", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("bloomMiB", leaf(LeafType::Int, DefaultRule::Int(256))),
    (
        "compression",
        leaf(LeafType::Enum(&["zstd:1", "zstd:3", "zstd:9", "none"]), DefaultRule::Str("zstd:3")),
    ),
    ("beacon", VENTI_BEACON),
]);

const FOSSIL: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("partition", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("ventiTarget", leaf(LeafType::Str, DefaultRule::VentiTarget)),
    ("snapshotInterval", leaf(LeafType::Str, DefaultRule::Str("15m"))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!564"))),
    ("beacon", FOSSIL_BEACON),
]);

const CPU_MIGRATION: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("maxConcurrentIn", leaf(LeafType::Int, DefaultRule::Int(4))),
]);

const CPU: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("exportRoot", leaf(LeafType::Str, DefaultRule::Str("/"))),
    ("requiredGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&["compute"]))),
    ("migration", CPU_MIGRATION),
]);

const GPU_INFER: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);

const GPU: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("devices", leaf(LeafType::ListOfInt, DefaultRule::IntList(&[0]))),
    ("headless", leaf(LeafType::Bool, DefaultRule::GpuHeadless)),
    ("requiredGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&["gpu"]))),
    ("inferDaemon", GPU_INFER),
]);

const DESKTOP_VDBAR: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("localWorkspaces", leaf(LeafType::Int, DefaultRule::Int(4))),
]);

const DESKTOP_PLUMBER: OptionNode =
    group(&[("enableR9Enroll", leaf(LeafType::Bool, DefaultRule::Bool(true)))]);

const DESKTOP: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("windowManager", leaf(LeafType::Enum(&["rio-gpui"]), DefaultRule::Str("rio-gpui"))),
    ("vdbar", DESKTOP_VDBAR),
    ("autoLaunch", leaf(LeafType::ListOfStr, DefaultRule::List(&["acme"]))),
    ("exportRemoteRio", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("plumber", DESKTOP_PLUMBER),
]);

const AUDIO: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::AudioEnable)),
    ("exportSink", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("instance", leaf(LeafType::Str, DefaultRule::AudioInstance)),
    ("hwDelayMs", leaf(LeafType::Int, DefaultRule::Int(12))),
]);

const R9SL: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("vcpus", leaf(LeafType::Int, DefaultRule::Int(4))),
    ("memoryMiB", leaf(LeafType::Int, DefaultRule::Int(4096))),
    ("kernel", leaf(LeafType::Str, DefaultRule::R9slKernel)),
    (
        "initramfs",
        leaf(LeafType::Str, DefaultRule::Str("/boot/linux/initramfs-waybridge.cpio.zst")),
    ),
    ("sharedMounts", leaf(LeafType::AttrsOfStr, DefaultRule::SharedMountsDefault)),
    ("seamlessWayland", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

const DMZ_WEB: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);
const DMZ_ENROLL: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);
const DMZ_EDGE: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);

const DMZ: OptionNode = group(&[("web", DMZ_WEB), ("enroll", DMZ_ENROLL), ("edge", DMZ_EDGE)]);

const CC_AGENT: OptionNode = group(&[(
    "enable",
    leaf(LeafType::Enum(&["auto", "always", "never"]), DefaultRule::Str("auto")),
)]);

const SERVICES: OptionNode = group(&[
    ("venti", VENTI),
    ("fossil", FOSSIL),
    ("cpu", CPU),
    ("gpu", GPU),
    ("desktop", DESKTOP),
    ("audio", AUDIO),
    ("r9sl", R9SL),
    ("dmz", DMZ),
    ("ccAgent", CC_AGENT),
]);

const SYSTEM_AUTO_UPGRADE: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("allowReboot", leaf(LeafType::Bool, DefaultRule::Bool(false))),
]);

const SYSTEM: OptionNode = group(&[
    ("stateVersion", leaf(LeafType::Str, DefaultRule::None)),
    ("arch", leaf(LeafType::Enum(&["x86_64", "amd64", "aarch64", "arm64"]), DefaultRule::Arch)),
    ("rootfsScore", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("autoUpgrade", SYSTEM_AUTO_UPGRADE),
]);

const BOOT_LOADER: OptionNode = group(&[
    ("partition", leaf(LeafType::Str, DefaultRule::Str("/dev/sdC0/9fat"))),
    ("maxGenerations", leaf(LeafType::Int, DefaultRule::Int(10))),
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

const BOOT_SWAP: OptionNode = group(&[("partition", leaf(LeafType::NullOrStr, DefaultRule::Null))]);

const BOOT_DISKS: OptionNode =
    group(&[("devices", leaf(LeafType::AttrsOfAttrs, DefaultRule::EmptyAttrs))]);

const BOOT: OptionNode = group(&[
    ("loader", BOOT_LOADER),
    ("kernelParams", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("nvram", BOOT_NVRAM),
    ("swap", BOOT_SWAP),
    ("disks", BOOT_DISKS),
]);

const NETWORKING: OptionNode = group(&[
    ("sysname", leaf(LeafType::Str, DefaultRule::None)),
    ("domain", leaf(LeafType::Str, DefaultRule::None)),
    ("interfaces", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("requireNoLegacy", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

const AUTHORITY: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    (
        "mode",
        leaf(
            LeafType::Enum(&["company-seed", "standalone", "subordinate-enroll"]),
            DefaultRule::Str("standalone"),
        ),
    ),
    ("rootCaPub", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("activeSigningKid", leaf(LeafType::Int, DefaultRule::AuthoritySigningKid)),
    ("clusterPskRef", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("crlValidityHours", leaf(LeafType::Int, DefaultRule::Int(168))),
    ("fleetNodesDir", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("groups", leaf(LeafType::AttrsOfInt, DefaultRule::GroupsDefault)),
    ("attenuatedGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
]);

const JOIN: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    (
        "authorityEndpoints",
        leaf(LeafType::ListOfStr, DefaultRule::List(&["ff02::9:9!9999", "239.9.9.9!9999"])),
    ),
    ("rootCaPub", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    (
        "enrollmentMethod",
        leaf(
            LeafType::Enum(&["interactive-sas", "token-file", "offline-bundle"]),
            DefaultRule::Str("interactive-sas"),
        ),
    ),
    ("tokenFile", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("bundleFile", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("requestedGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
]);

const DISCOVER: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("autoMountDom", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

const MESH: OptionNode = group(&[("authority", AUTHORITY), ("join", JOIN), ("discover", DISCOVER)]);

const USERS: OptionNode = group(&[("principals", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs))]);

pub const OPTION_ROOT: OptionNode = group(&[
    ("system", SYSTEM),
    ("boot", BOOT),
    ("networking", NETWORKING),
    ("mesh", MESH),
    ("services", SERVICES),
    ("users", USERS),
]);

pub fn lookup(path: &[String]) -> Option<&'static OptionNode> {
    let mut node = &OPTION_ROOT;
    for segment in path {
        let (_, child) = node.children.iter().find(|(name, _)| name == segment)?;
        node = child;
    }
    Some(node)
}

pub fn is_group(path: &[String]) -> bool {
    lookup(path).is_some_and(|node| node.kind == OptionKind::Group)
}

pub fn is_leaf(path: &[String]) -> bool {
    lookup(path).is_some_and(|node| matches!(node.kind, OptionKind::Leaf(_)))
}

pub fn leaf_type(path: &[String]) -> Option<LeafType> {
    match lookup(path)?.kind {
        OptionKind::Leaf(kind) => Some(kind),
        OptionKind::Group => None,
    }
}

pub fn default_rule(path: &[String]) -> Option<DefaultRule> {
    lookup(path).map(|node| node.default)
}

pub fn child_names(path: &[String]) -> Vec<&'static str> {
    lookup(path)
        .map(|node| node.children.iter().map(|(name, _)| *name).collect())
        .unwrap_or_default()
}

pub fn node_has_default(node: &OptionNode) -> bool {
    node.default != DefaultRule::None
        || node.children.iter().any(|(_, child)| node_has_default(child))
}

pub fn defaulted_child_names(path: &[String]) -> Vec<&'static str> {
    lookup(path)
        .map(|node| {
            node.children
                .iter()
                .filter(|(_, child)| node_has_default(child))
                .map(|(name, _)| *name)
                .collect()
        })
        .unwrap_or_default()
}

pub fn normalize_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        _ => None,
    }
}

/// Evaluates a declared default.  Static rules are independent of `config`;
/// dynamic rules read the relevant option paths, exactly like the Nix
/// `mkOption.default` expressions in `nix/modules/r9-node-options.nix`.
pub fn default_value(
    path: &[String],
    rule: DefaultRule,
    default_arch: &str,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
) -> Result<NixValue, NixCfgError> {
    let span = SourceSpan::synthetic(format!("<default:{}>", path.join(".")));
    let static_value = match rule {
        DefaultRule::None => return Err(required_option_error(path)),
        DefaultRule::Bool(value) => Some(NixValue::Bool(value)),
        DefaultRule::Int(value) => Some(NixValue::Int(value)),
        DefaultRule::Str(value) => Some(NixValue::Str(value.to_owned())),
        DefaultRule::Null => Some(NixValue::Null),
        DefaultRule::List(items) => Some(NixValue::List(
            items.iter().map(|item| NixValue::Str((*item).to_owned())).collect(),
        )),
        DefaultRule::IntList(items) => {
            Some(NixValue::List(items.iter().copied().map(NixValue::Int).collect()))
        }
        DefaultRule::EmptyAttrs => Some(NixValue::Attrs(BTreeMap::new())),
        DefaultRule::GroupsDefault => Some(default_groups(&span)),
        DefaultRule::SharedMountsDefault => Some(default_shared_mounts(&span)),
        DefaultRule::Arch => Some(NixValue::Str(default_arch.to_owned())),
        DefaultRule::AuthoritySigningKid
        | DefaultRule::UnlockPolicy
        | DefaultRule::VentiTarget
        | DefaultRule::GpuHeadless
        | DefaultRule::AudioEnable
        | DefaultRule::AudioInstance
        | DefaultRule::R9slKernel => None,
    };
    if let Some(value) = static_value {
        return Ok(value);
    }

    match rule {
        DefaultRule::AuthoritySigningKid => {
            let mode = resolve_str(fixpoint, budget, &["mesh", "authority", "mode"], &span)?;
            Ok(NixValue::Int(if mode == "company-seed" { 2 } else { 1 }))
        }
        DefaultRule::UnlockPolicy => {
            let authority_enabled =
                resolve_bool(fixpoint, budget, &["mesh", "authority", "enable"], &span)?;
            let mode = resolve_str(fixpoint, budget, &["mesh", "authority", "mode"], &span)?;
            let join_enabled = resolve_bool(fixpoint, budget, &["mesh", "join", "enable"], &span)?;
            let policy = if authority_enabled && mode == "company-seed" {
                "dual-operator"
            } else if join_enabled {
                "platform-seed"
            } else {
                "passphrase"
            };
            Ok(NixValue::Str(policy.to_owned()))
        }
        DefaultRule::VentiTarget => {
            let enabled = resolve_bool(fixpoint, budget, &["services", "venti", "enable"], &span)?;
            Ok(NixValue::Str(if enabled { "local" } else { "discover" }.to_owned()))
        }
        DefaultRule::GpuHeadless => {
            let desktop =
                resolve_bool(fixpoint, budget, &["services", "desktop", "enable"], &span)?;
            Ok(NixValue::Bool(!desktop))
        }
        DefaultRule::AudioEnable => {
            let desktop =
                resolve_bool(fixpoint, budget, &["services", "desktop", "enable"], &span)?;
            Ok(NixValue::Bool(desktop))
        }
        DefaultRule::AudioInstance => {
            let sysname = resolve_str(fixpoint, budget, &["networking", "sysname"], &span)?;
            Ok(NixValue::Str(sysname))
        }
        DefaultRule::R9slKernel => {
            let arch = resolve_str(fixpoint, budget, &["system", "arch"], &span)?;
            let normalized = normalize_arch(&arch).ok_or_else(|| NixCfgError::SchemaInvariant {
                code: "E_INVALID_ARCH",
                message: format!("unsupported system.arch '{arch}' (expected x86_64 or aarch64)"),
            })?;
            Ok(NixValue::Str(
                if normalized == "aarch64" { "/boot/linux/Image" } else { "/boot/linux/bzImage" }
                    .to_owned(),
            ))
        }
        _ => unreachable!(),
    }
}

fn required_option_error(path: &[String]) -> NixCfgError {
    NixCfgError::TypeMismatch {
        attr_path: path.join("."),
        expected: "non-null value (required option)",
        found: "unset".to_owned(),
        span: None,
    }
}

fn resolve_str(
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    path: &[&str],
    span: &SourceSpan,
) -> Result<String, NixCfgError> {
    let path: Vec<String> = path.iter().map(|segment| (*segment).to_owned()).collect();
    let value = fixpoint.resolve_config_path(&path, span, budget)?;
    let value = force_value(value, fixpoint, budget, 0)?;
    match value {
        NixValue::Str(text) => Ok(text),
        other => Err(NixCfgError::TypeMismatch {
            attr_path: path.join("."),
            expected: "string",
            found: other.type_name().to_owned(),
            span: Some(span.clone()),
        }),
    }
}

fn resolve_bool(
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    path: &[&str],
    span: &SourceSpan,
) -> Result<bool, NixCfgError> {
    let path: Vec<String> = path.iter().map(|segment| (*segment).to_owned()).collect();
    let value = fixpoint.resolve_config_path(&path, span, budget)?;
    let value = force_value(value, fixpoint, budget, 0)?;
    match value {
        NixValue::Bool(flag) => Ok(flag),
        other => Err(NixCfgError::TypeMismatch {
            attr_path: path.join("."),
            expected: "bool",
            found: other.type_name().to_owned(),
            span: Some(span.clone()),
        }),
    }
}

fn default_groups(span: &SourceSpan) -> NixValue {
    let mut groups = BTreeMap::new();
    for (name, bit) in [("wheel", 0), ("compute", 1), ("storage", 2), ("gpu", 3), ("members", 4)] {
        groups.insert(
            name.to_owned(),
            AnnotatedValue { value: NixValue::Int(bit), span: span.clone() },
        );
    }
    NixValue::Attrs(groups)
}

fn default_shared_mounts(span: &SourceSpan) -> NixValue {
    let mut mounts = BTreeMap::new();
    mounts.insert(
        "r9host".to_owned(),
        AnnotatedValue { value: NixValue::Str("/usr".to_owned()), span: span.clone() },
    );
    NixValue::Attrs(mounts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_tree_marks_documented_groups_and_leaves() {
        assert!(is_group(&["services".to_owned()]));
        assert!(is_group(&["services".to_owned(), "venti".to_owned()]));
        assert!(is_leaf(&["services".to_owned(), "venti".to_owned(), "enable".to_owned()]));
        assert!(!is_leaf(&["services".to_owned()]));
        assert!(!is_group(&["services".to_owned(), "venti".to_owned(), "enable".to_owned()]));
    }

    #[test]
    fn required_options_have_no_default() {
        assert_eq!(
            default_rule(&["system".to_owned(), "stateVersion".to_owned()]),
            Some(DefaultRule::None)
        );
        assert_eq!(
            default_rule(&["networking".to_owned(), "sysname".to_owned()]),
            Some(DefaultRule::None)
        );
        assert!(node_has_default(&OPTION_ROOT));
    }

    #[test]
    fn defaulted_child_names_skip_required_leaves() {
        let system = vec!["system".to_owned()];
        let names = defaulted_child_names(&system);
        assert!(names.contains(&"arch"));
        assert!(!names.contains(&"stateVersion"));
    }

    #[test]
    fn normalize_arch_accepts_both_spellings() {
        assert_eq!(normalize_arch("x86_64"), Some("x86_64"));
        assert_eq!(normalize_arch("amd64"), Some("x86_64"));
        assert_eq!(normalize_arch("aarch64"), Some("aarch64"));
        assert_eq!(normalize_arch("arm64"), Some("aarch64"));
        assert_eq!(normalize_arch("riscv64"), None);
    }
}
