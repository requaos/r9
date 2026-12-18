//! The Plan r9 option tree, evaluator-visible defaults, and typed
//! `NodeSpec` validation.
//!
//! The tree is shared by the demand-driven fixpoint (which must answer
//! `config.services.gpu.headless` even when no module defines it) and the
//! typed projection/canonical JSON in the second half of this file.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use r9_desktop_config::{ColorRole, DesktopError, RawDesktopSettings, RawScrollStep};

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
    IntOrStr,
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
    InitrdPackages,
    SystemPackages,
    SourceTrees,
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

const NULL_STR: OptionNode = leaf(LeafType::NullOrStr, DefaultRule::Null);

const fn int(value: i64) -> OptionNode {
    leaf(LeafType::Int, DefaultRule::Int(value))
}

const fn str_leaf(value: &'static str) -> OptionNode {
    leaf(LeafType::Str, DefaultRule::Str(value))
}

const fn bool_leaf(value: bool) -> OptionNode {
    leaf(LeafType::Bool, DefaultRule::Bool(value))
}

const DESKTOP_BACKGROUND: OptionNode =
    group(&[("image", NULL_STR), ("fit", str_leaf("cover")), ("color", NULL_STR)]);

// Same order as `r9_desktop_config::ColorRole::ALL`.
const DESKTOP_THEME_COLORS: OptionNode = group(&[
    ("desktop", NULL_STR),
    ("windowBg", NULL_STR),
    ("windowBgUnfocused", NULL_STR),
    ("windowFg", NULL_STR),
    ("cursor", NULL_STR),
    ("focusBorder", NULL_STR),
    ("idleBorder", NULL_STR),
    ("scrollBg", NULL_STR),
    ("scrollThumb", NULL_STR),
    ("scrollRule", NULL_STR),
    ("menuBg", NULL_STR),
    ("menuBorder", NULL_STR),
    ("menuHover", NULL_STR),
    ("menuText", NULL_STR),
    ("menuHoverText", NULL_STR),
    ("sweep", NULL_STR),
    ("selectionBg", NULL_STR),
    ("selectionFg", NULL_STR),
    ("pointerFill", NULL_STR),
    ("pointerOutline", NULL_STR),
    ("titleBg", NULL_STR),
    ("titleFocused", NULL_STR),
    ("titleIdle", NULL_STR),
    ("gpuPlaceholder", NULL_STR),
    ("vdbarBg", NULL_STR),
    ("vdbarActive", NULL_STR),
    ("vdbarTab", NULL_STR),
    ("vdbarText", NULL_STR),
    ("vdbarBadge", NULL_STR),
]);

const DESKTOP_THEME: OptionNode = group(&[
    ("preset", str_leaf("plan9-classic")),
    ("colors", DESKTOP_THEME_COLORS),
    ("borderWidth", int(4)),
]);

const DESKTOP_DROP_SHADOW: OptionNode = group(&[
    ("enable", bool_leaf(false)),
    ("offsetX", int(4)),
    ("offsetY", int(6)),
    ("radius", int(8)),
    ("spread", int(0)),
    ("color", str_leaf("#000000")),
    ("opacity", int(35)),
]);

const DESKTOP_WINDOW_OPACITY: OptionNode = group(&[("focused", int(100)), ("unfocused", int(100))]);

const DESKTOP_EFFECTS: OptionNode =
    group(&[("dropShadow", DESKTOP_DROP_SHADOW), ("windowOpacity", DESKTOP_WINDOW_OPACITY)]);

const DESKTOP_SHELL_FONT: OptionNode = group(&[
    ("source", str_leaf("builtin")),
    ("family", str_leaf("mono")),
    ("path", NULL_STR),
    ("scale", int(2)),
    ("size", int(0)),
    ("lineSpacing", int(2)),
    ("padding", int(6)),
    ("weight", str_leaf("normal")),
    ("antialias", bool_leaf(false)),
]);

const DESKTOP_SHELL: OptionNode = group(&[("font", DESKTOP_SHELL_FONT)]);

const DESKTOP_MOUSE: OptionNode = group(&[
    ("bindings", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("chordWindowMs", int(55)),
    ("chordSlopPx", int(4)),
]);

const DESKTOP_SCROLL_WHEEL: OptionNode = group(&[("enable", bool_leaf(true))]);

const DESKTOP_SCROLL: OptionNode = group(&[
    ("linesPerStep", leaf(LeafType::IntOrStr, DefaultRule::Int(1))),
    ("invert", bool_leaf(false)),
    ("followsPointer", bool_leaf(true)),
    ("wheel", DESKTOP_SCROLL_WHEEL),
]);

const DESKTOP_INPUT: OptionNode = group(&[("mouse", DESKTOP_MOUSE), ("scroll", DESKTOP_SCROLL)]);

/// Customization groups whose keys are closed: unknown keys are rejected.
pub const DESKTOP_CUSTOMIZATION_GROUPS: &[&str] =
    &["background", "theme", "effects", "shell", "input"];

const DESKTOP: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("windowManager", leaf(LeafType::Enum(&["rio-gpui"]), DefaultRule::Str("rio-gpui"))),
    ("vdbar", DESKTOP_VDBAR),
    ("autoLaunch", leaf(LeafType::ListOfStr, DefaultRule::List(&["acme"]))),
    ("exportRemoteRio", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("plumber", DESKTOP_PLUMBER),
    ("background", DESKTOP_BACKGROUND),
    ("theme", DESKTOP_THEME),
    ("effects", DESKTOP_EFFECTS),
    ("shell", DESKTOP_SHELL),
    ("input", DESKTOP_INPUT),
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
    ("pkgIndex", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("autoUpgrade", SYSTEM_AUTO_UPGRADE),
]);

const BOOT_INITRD: OptionNode = group(&[
    ("profile", leaf(LeafType::Enum(&["local", "net", "install"]), DefaultRule::Str("local"))),
    ("packages", leaf(LeafType::ListOfStr, DefaultRule::InitrdPackages)),
]);

const ENVIRONMENT: OptionNode = group(&[
    ("systemPackages", leaf(LeafType::ListOfStr, DefaultRule::SystemPackages)),
    ("sourceTrees", leaf(LeafType::ListOfStr, DefaultRule::SourceTrees)),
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
    ("initrd", BOOT_INITRD),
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
    ("environment", ENVIRONMENT),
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

/// True for `services.desktop` and every group beneath it.
pub fn is_closed_group(path: &[String]) -> bool {
    path.len() >= 2 && path[0] == "services" && path[1] == "desktop" && is_group(path)
}

/// True for a group that is, or is an ancestor of, a closed group.
pub fn may_contain_closed_group(path: &[String]) -> bool {
    is_group(path)
        && (is_closed_group(path)
            || (path.len() < 2 && path.iter().zip(["services", "desktop"]).all(|(a, b)| a == b)))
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
        | DefaultRule::R9slKernel
        | DefaultRule::InitrdPackages
        | DefaultRule::SystemPackages
        | DefaultRule::SourceTrees => None,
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
        DefaultRule::InitrdPackages => {
            let profile = resolve_str(fixpoint, budget, &["boot", "initrd", "profile"], &span)?;
            let packages = crate::pkgs::initrd_profile_packages(&profile).ok_or_else(|| {
                NixCfgError::TypeMismatch {
                    attr_path: "boot.initrd.profile".to_owned(),
                    expected: "enum string (local, net, install)",
                    found: format!("string({profile})"),
                    span: Some(span.clone()),
                }
            })?;
            Ok(NixValue::List(packages.into_iter().map(NixValue::Str).collect()))
        }
        DefaultRule::SystemPackages => {
            let mut packages: Vec<String> =
                crate::pkgs::BASE_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()).collect();
            if resolve_bool(fixpoint, budget, &["services", "cpu", "migration", "enable"], &span)? {
                packages.push("migd".to_owned());
                packages.push("migctl".to_owned());
            }
            if resolve_bool(fixpoint, budget, &["services", "venti", "enable"], &span)? {
                packages.push("ventisrv".to_owned());
            }
            if resolve_bool(fixpoint, budget, &["services", "fossil", "enable"], &span)? {
                packages.push("fossilsrv".to_owned());
            }
            if resolve_bool(fixpoint, budget, &["services", "desktop", "enable"], &span)? {
                packages.extend(
                    crate::pkgs::DESKTOP_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()),
                );
            }
            Ok(NixValue::List(packages.into_iter().map(NixValue::Str).collect()))
        }
        DefaultRule::SourceTrees => {
            let desktop =
                resolve_bool(fixpoint, budget, &["services", "desktop", "enable"], &span)?;
            let trees: Vec<&str> =
                if desktop { crate::pkgs::DESKTOP_SOURCE_TREES.to_vec() } else { Vec::new() };
            Ok(NixValue::List(
                trees.into_iter().map(|name| NixValue::Str(name.to_owned())).collect(),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "x86_64" | "amd64" => Some(Self::X86_64),
            "aarch64" | "arm64" => Some(Self::Aarch64),
            _ => None,
        }
    }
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
pub enum AuthorityMode {
    CompanySeed,
    Standalone,
    SubordinateEnroll,
}

impl AuthorityMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CompanySeed => "company-seed",
            Self::Standalone => "standalone",
            Self::SubordinateEnroll => "subordinate-enroll",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnrollmentMethod {
    InteractiveSas,
    TokenFile,
    OfflineBundle,
}

impl EnrollmentMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InteractiveSas => "interactive-sas",
            Self::TokenFile => "token-file",
            Self::OfflineBundle => "offline-bundle",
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
pub struct EnvironmentSpec {
    pub system_packages: Vec<String>,
    pub source_trees: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoritySpec {
    pub enable: bool,
    pub mode: AuthorityMode,
    pub root_ca_pub: Option<String>,
    pub active_signing_kid: u32,
    pub cluster_psk_ref: Option<String>,
    pub fleet_nodes_dir: Option<String>,
    pub groups: BTreeMap<String, u8>,
    pub attenuated_groups: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinSpec {
    pub enable: bool,
    pub authority_endpoints: Vec<String>,
    pub root_ca_pub: Option<String>,
    pub enrollment_method: EnrollmentMethod,
    pub token_file: Option<String>,
    pub bundle_file: Option<String>,
    pub requested_groups: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VentiRole {
    pub enable: bool,
    pub listen_addr: String,
    pub arenas: Vec<String>,
    pub index: Vec<String>,
    pub compression: String,
    pub beacon_tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FossilRole {
    pub enable: bool,
    pub partition: Option<String>,
    pub venti_target: String,
    pub snapshot_interval: String,
    pub listen_addr: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuRole {
    pub enable: bool,
    pub export_root: String,
    pub required_groups: Vec<String>,
    pub migration_enable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuRole {
    pub enable: bool,
    pub headless: bool,
    pub required_groups: Vec<String>,
    pub infer_daemon: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopRole {
    pub enable: bool,
    pub vdbar_enable: bool,
    pub local_workspaces: u32,
    pub auto_launch: Vec<String>,
    pub export_remote_rio: bool,
    pub settings: r9_desktop_config::DesktopSettings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioRole {
    pub enable: bool,
    pub export_sink: bool,
    pub instance: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct R9SlRole {
    pub enable: bool,
    pub vcpus: u32,
    pub memory_mib: u32,
    pub seamless_wayland: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmzRoles {
    pub web_enable: bool,
    pub enroll_enable: bool,
    pub edge_enable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRoles {
    pub venti: VentiRole,
    pub fossil: FossilRole,
    pub cpu: CpuRole,
    pub gpu: GpuRole,
    pub desktop: DesktopRole,
    pub audio: AudioRole,
    pub r9sl: R9SlRole,
    pub dmz: DmzRoles,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeSpec {
    pub state_version: String,
    pub arch: Arch,
    pub rootfs_score: Option<String>,
    pub auto_upgrade: bool,
    pub sysname: String,
    pub domain: String,
    pub require_no_legacy: bool,
    pub nvram_partition: String,
    pub unlock_policy: UnlockPolicy,
    pub kernel_params: Vec<String>,
    pub initrd: BootInitrdSpec,
    pub environment: EnvironmentSpec,
    pub pkg_index: Option<String>,
    pub authority: AuthoritySpec,
    pub join: JoinSpec,
    pub services: ServiceRoles,
}

impl NodeSpec {
    pub fn from_evaluated_nix(root: &NixValue, default_arch: &str) -> Result<Self, NixCfgError> {
        let NixValue::Attrs(top) = root else {
            return Err(NixCfgError::TypeMismatch {
                attr_path: "<root>".to_owned(),
                expected: "attrset",
                found: root.type_name().to_owned(),
                span: None,
            });
        };

        let system = get_submap(top, "system")?;
        let boot = get_submap(top, "boot")?;
        let environment = get_submap(top, "environment")?;
        let networking = get_submap(top, "networking")?;
        let mesh = get_submap(top, "mesh")?;
        let services = get_submap(top, "services")?;

        let state_version = req_str(&system, "system.stateVersion", "stateVersion")?;
        let arch_str =
            opt_str(&system, "system.arch", "arch")?.unwrap_or_else(|| default_arch.to_owned());
        let arch = Arch::parse(&arch_str).ok_or_else(|| NixCfgError::SchemaInvariant {
            code: "E_INVALID_ARCH",
            message: format!("unsupported system.arch '{arch_str}' (expected x86_64 or aarch64)"),
        })?;
        let rootfs_score = opt_str(&system, "system.rootfsScore", "rootfsScore")?;
        let pkg_index = opt_str(&system, "system.pkgIndex", "pkgIndex")?;
        let auto_upgrade_map = get_submap(&system, "autoUpgrade")?;
        let auto_upgrade =
            opt_bool(&auto_upgrade_map, "system.autoUpgrade.enable", "enable")?.unwrap_or(false);

        let sysname = req_str(&networking, "networking.sysname", "sysname")?;
        let domain = req_str(&networking, "networking.domain", "domain")?;
        let require_no_legacy =
            opt_bool(&networking, "networking.requireNoLegacy", "requireNoLegacy")?.unwrap_or(true);

        let authority_map = get_submap(&mesh, "authority")?;
        let authority_enable =
            opt_bool(&authority_map, "mesh.authority.enable", "enable")?.unwrap_or(false);
        let mode_str = opt_str(&authority_map, "mesh.authority.mode", "mode")?
            .unwrap_or_else(|| "standalone".to_owned());
        let mode = match mode_str.as_str() {
            "company-seed" => AuthorityMode::CompanySeed,
            "standalone" => AuthorityMode::Standalone,
            "subordinate-enroll" => AuthorityMode::SubordinateEnroll,
            other => {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INVALID_AUTH_MODE",
                    message: format!("unknown mesh.authority.mode '{other}'"),
                });
            }
        };
        let default_signing_kid = if mode == AuthorityMode::CompanySeed { 2 } else { 1 };
        let active_signing_kid =
            opt_u32(&authority_map, "mesh.authority.activeSigningKid", "activeSigningKid")?
                .unwrap_or(default_signing_kid);
        let root_ca_pub = opt_str(&authority_map, "mesh.authority.rootCaPub", "rootCaPub")?;
        let cluster_psk_ref =
            opt_str(&authority_map, "mesh.authority.clusterPskRef", "clusterPskRef")?;
        let fleet_nodes_dir =
            opt_path_or_str(&authority_map, "mesh.authority.fleetNodesDir", "fleetNodesDir")?;
        let attenuated_groups =
            opt_str_list(&authority_map, "mesh.authority.attenuatedGroups", "attenuatedGroups")?
                .unwrap_or_default();
        let groups = parse_groups(&authority_map)?;

        let join_map = get_submap(&mesh, "join")?;
        let join_enable = opt_bool(&join_map, "mesh.join.enable", "enable")?.unwrap_or(false);
        let authority_endpoints =
            opt_str_list(&join_map, "mesh.join.authorityEndpoints", "authorityEndpoints")?
                .unwrap_or_else(|| vec!["ff02::9:9!9999".to_owned(), "239.9.9.9!9999".to_owned()]);
        let join_root_ca_pub = opt_str(&join_map, "mesh.join.rootCaPub", "rootCaPub")?;
        let enrollment_str = opt_str(&join_map, "mesh.join.enrollmentMethod", "enrollmentMethod")?
            .unwrap_or_else(|| "interactive-sas".to_owned());
        let enrollment_method = match enrollment_str.as_str() {
            "interactive-sas" => EnrollmentMethod::InteractiveSas,
            "token-file" => EnrollmentMethod::TokenFile,
            "offline-bundle" => EnrollmentMethod::OfflineBundle,
            other => {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INVALID_ENROLL_METHOD",
                    message: format!("unknown mesh.join.enrollmentMethod '{other}'"),
                });
            }
        };
        let token_file = opt_path_or_str(&join_map, "mesh.join.tokenFile", "tokenFile")?;
        let bundle_file = opt_path_or_str(&join_map, "mesh.join.bundleFile", "bundleFile")?;
        let requested_groups =
            opt_str_list(&join_map, "mesh.join.requestedGroups", "requestedGroups")?
                .unwrap_or_default();

        let nvram_map = get_submap(&boot, "nvram")?;
        let nvram_partition = opt_path_or_str(&nvram_map, "boot.nvram.partition", "partition")?
            .unwrap_or_else(|| "/dev/sdC0/r9nvram".to_owned());
        let default_unlock = if authority_enable && mode == AuthorityMode::CompanySeed {
            "dual-operator"
        } else if join_enable {
            "platform-seed"
        } else {
            "passphrase"
        };
        let unlock_str = opt_str(&nvram_map, "boot.nvram.unlockPolicy", "unlockPolicy")?
            .unwrap_or_else(|| default_unlock.to_owned());
        let unlock_policy = match unlock_str.as_str() {
            "passphrase" => UnlockPolicy::Passphrase,
            "platform-seed" => UnlockPolicy::PlatformSeed,
            "ephemeral" => UnlockPolicy::Ephemeral,
            "dual-operator" => UnlockPolicy::DualOperator,
            other => {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INVALID_UNLOCK_POLICY",
                    message: format!("unknown boot.nvram.unlockPolicy '{other}'"),
                });
            }
        };
        let kernel_params =
            opt_str_list(&boot, "boot.kernelParams", "kernelParams")?.unwrap_or_default();

        let initrd_map = get_submap(&boot, "initrd")?;
        let initrd_profile_str = opt_str(&initrd_map, "boot.initrd.profile", "profile")?
            .unwrap_or_else(|| "local".to_owned());
        let initrd_profile =
            InitrdProfile::parse(&initrd_profile_str).ok_or_else(|| NixCfgError::TypeMismatch {
                attr_path: "boot.initrd.profile".to_owned(),
                expected: "enum string (local, net, install)",
                found: format!("string({initrd_profile_str})"),
                span: None,
            })?;
        let raw_initrd_packages = opt_str_list(&initrd_map, "boot.initrd.packages", "packages")?
            .unwrap_or_else(|| {
                crate::pkgs::initrd_profile_packages(initrd_profile.as_str()).unwrap_or_default()
            });
        let raw_system_packages =
            opt_str_list(&environment, "environment.systemPackages", "systemPackages")?
                .unwrap_or_else(|| {
                    crate::pkgs::BASE_SYSTEM_PACKAGES
                        .iter()
                        .map(|name| (*name).to_owned())
                        .collect()
                });
        let raw_source_trees =
            opt_str_list(&environment, "environment.sourceTrees", "sourceTrees")?
                .unwrap_or_default();

        let venti_map = get_submap(&services, "venti")?;
        let venti_enable =
            opt_bool(&venti_map, "services.venti.enable", "enable")?.unwrap_or(false);
        let venti_beacon = get_submap(&venti_map, "beacon")?;
        let venti = VentiRole {
            enable: venti_enable,
            listen_addr: opt_str(&venti_map, "services.venti.listenAddr", "listenAddr")?
                .unwrap_or_else(|| "tcp!*!17034".to_owned()),
            arenas: opt_path_list(&venti_map, "services.venti.arenas", "arenas")?
                .unwrap_or_default(),
            index: opt_path_list(&venti_map, "services.venti.index", "index")?.unwrap_or_default(),
            compression: opt_str(&venti_map, "services.venti.compression", "compression")?
                .unwrap_or_else(|| "zstd:3".to_owned()),
            beacon_tags: opt_str_list(&venti_beacon, "services.venti.beacon.tags", "tags")?
                .unwrap_or_else(|| vec!["blake3".to_owned(), "zstd".to_owned()]),
        };

        let fossil_map = get_submap(&services, "fossil")?;
        let fossil_enable =
            opt_bool(&fossil_map, "services.fossil.enable", "enable")?.unwrap_or(false);
        let default_venti_target = if venti_enable { "local" } else { "discover" };
        let fossil = FossilRole {
            enable: fossil_enable,
            partition: opt_path_or_str(&fossil_map, "services.fossil.partition", "partition")?,
            venti_target: opt_str(&fossil_map, "services.fossil.ventiTarget", "ventiTarget")?
                .unwrap_or_else(|| default_venti_target.to_owned()),
            snapshot_interval: opt_str(
                &fossil_map,
                "services.fossil.snapshotInterval",
                "snapshotInterval",
            )?
            .unwrap_or_else(|| "15m".to_owned()),
            listen_addr: opt_str(&fossil_map, "services.fossil.listenAddr", "listenAddr")?
                .unwrap_or_else(|| "tcp!*!564".to_owned()),
        };

        let cpu_map = get_submap(&services, "cpu")?;
        let cpu_migration = get_submap(&cpu_map, "migration")?;
        let cpu = CpuRole {
            enable: opt_bool(&cpu_map, "services.cpu.enable", "enable")?.unwrap_or(false),
            export_root: opt_path_or_str(&cpu_map, "services.cpu.exportRoot", "exportRoot")?
                .unwrap_or_else(|| "/".to_owned()),
            required_groups: opt_str_list(
                &cpu_map,
                "services.cpu.requiredGroups",
                "requiredGroups",
            )?
            .unwrap_or_else(|| vec!["compute".to_owned()]),
            migration_enable: opt_bool(&cpu_migration, "services.cpu.migration.enable", "enable")?
                .unwrap_or(true),
        };

        let desktop_map = get_submap(&services, "desktop")?;
        let desktop_enable =
            opt_bool(&desktop_map, "services.desktop.enable", "enable")?.unwrap_or(false);
        let vdbar_map = get_submap(&desktop_map, "vdbar")?;
        let desktop_raw = project_desktop_settings(&desktop_map)?;
        let desktop_checked = r9_desktop_config::validate(&desktop_raw);
        let desktop = DesktopRole {
            enable: desktop_enable,
            vdbar_enable: opt_bool(&vdbar_map, "services.desktop.vdbar.enable", "enable")?
                .unwrap_or(true),
            local_workspaces: opt_u32(
                &vdbar_map,
                "services.desktop.vdbar.localWorkspaces",
                "localWorkspaces",
            )?
            .unwrap_or(4),
            auto_launch: opt_str_list(&desktop_map, "services.desktop.autoLaunch", "autoLaunch")?
                .unwrap_or_else(|| vec!["acme".to_owned()]),
            export_remote_rio: opt_bool(
                &desktop_map,
                "services.desktop.exportRemoteRio",
                "exportRemoteRio",
            )?
            .unwrap_or(false),
            settings: desktop_checked.clone().unwrap_or_default(),
        };

        let gpu_map = get_submap(&services, "gpu")?;
        let gpu_infer = get_submap(&gpu_map, "inferDaemon")?;
        let gpu = GpuRole {
            enable: opt_bool(&gpu_map, "services.gpu.enable", "enable")?.unwrap_or(false),
            headless: opt_bool(&gpu_map, "services.gpu.headless", "headless")?
                .unwrap_or(!desktop_enable),
            required_groups: opt_str_list(
                &gpu_map,
                "services.gpu.requiredGroups",
                "requiredGroups",
            )?
            .unwrap_or_else(|| vec!["gpu".to_owned()]),
            infer_daemon: opt_bool(&gpu_infer, "services.gpu.inferDaemon.enable", "enable")?
                .unwrap_or(false),
        };

        let audio_map = get_submap(&services, "audio")?;
        let audio = AudioRole {
            enable: opt_bool(&audio_map, "services.audio.enable", "enable")?
                .unwrap_or(desktop_enable),
            export_sink: opt_bool(&audio_map, "services.audio.exportSink", "exportSink")?
                .unwrap_or(false),
            instance: opt_str(&audio_map, "services.audio.instance", "instance")?
                .unwrap_or_else(|| sysname.clone()),
        };

        let r9sl_map = get_submap(&services, "r9sl")?;
        let r9sl = R9SlRole {
            enable: opt_bool(&r9sl_map, "services.r9sl.enable", "enable")?.unwrap_or(false),
            vcpus: opt_u32(&r9sl_map, "services.r9sl.vcpus", "vcpus")?.unwrap_or(4),
            memory_mib: opt_u32(&r9sl_map, "services.r9sl.memoryMiB", "memoryMiB")?.unwrap_or(4096),
            seamless_wayland: opt_bool(
                &r9sl_map,
                "services.r9sl.seamlessWayland",
                "seamlessWayland",
            )?
            .unwrap_or(true),
        };

        let dmz_map = get_submap(&services, "dmz")?;
        let dmz_web = get_submap(&dmz_map, "web")?;
        let dmz_enroll = get_submap(&dmz_map, "enroll")?;
        let dmz_edge = get_submap(&dmz_map, "edge")?;
        let dmz = DmzRoles {
            web_enable: opt_bool(&dmz_web, "services.dmz.web.enable", "enable")?.unwrap_or(false),
            enroll_enable: opt_bool(&dmz_enroll, "services.dmz.enroll.enable", "enable")?
                .unwrap_or(false),
            edge_enable: opt_bool(&dmz_edge, "services.dmz.edge.enable", "enable")?
                .unwrap_or(false),
        };

        let mut effective_initrd = raw_initrd_packages.clone();
        if fossil.enable {
            effective_initrd.push("fossilsrv".to_owned());
        }
        let mut effective_system = raw_system_packages.clone();
        if cpu.migration_enable {
            effective_system.push("migd".to_owned());
            effective_system.push("migctl".to_owned());
        }
        if venti.enable {
            effective_system.push("ventisrv".to_owned());
        }
        if fossil.enable {
            effective_system.push("fossilsrv".to_owned());
        }
        if desktop.enable {
            effective_system
                .extend(crate::pkgs::DESKTOP_SYSTEM_PACKAGES.iter().map(|name| (*name).to_owned()));
        }
        let mut effective_source_trees = raw_source_trees.clone();
        if desktop.enable {
            effective_source_trees
                .extend(crate::pkgs::DESKTOP_SOURCE_TREES.iter().map(|name| (*name).to_owned()));
        }
        normalize_packages(&mut effective_initrd);
        normalize_packages(&mut effective_system);
        normalize_packages(&mut effective_source_trees);

        let spec = Self {
            state_version,
            arch,
            rootfs_score,
            auto_upgrade,
            sysname,
            domain,
            require_no_legacy,
            nvram_partition,
            unlock_policy,
            kernel_params,
            initrd: BootInitrdSpec { profile: initrd_profile, packages: effective_initrd },
            environment: EnvironmentSpec {
                system_packages: effective_system,
                source_trees: effective_source_trees,
            },
            pkg_index,
            authority: AuthoritySpec {
                enable: authority_enable,
                mode,
                root_ca_pub,
                active_signing_kid,
                cluster_psk_ref,
                fleet_nodes_dir,
                groups,
                attenuated_groups,
            },
            join: JoinSpec {
                enable: join_enable,
                authority_endpoints,
                root_ca_pub: join_root_ca_pub,
                enrollment_method,
                token_file,
                bundle_file,
                requested_groups,
            },
            services: ServiceRoles { venti, fossil, cpu, gpu, desktop, audio, r9sl, dmz },
        };
        validate_package_invariants(
            &raw_initrd_packages,
            &raw_system_packages,
            &raw_source_trees,
            initrd_profile,
            spec.services.fossil.enable,
        )?;
        spec.validate_invariants()?;
        desktop_checked.map_err(desktop_invariant)?;
        Ok(spec)
    }

    pub fn validate_invariants(&self) -> Result<(), NixCfgError> {
        if self.sysname.is_empty()
            || self.sysname.len() > 63
            || !self
                .sysname
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_INVALID_SYSNAME",
                message: format!(
                    "networking.sysname '{}' must be 1..=63 chars of [a-z0-9-]",
                    self.sysname
                ),
            });
        }

        if self.authority.enable && self.join.enable {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_TOPOLOGY_CONFLICT",
                message: "mesh.authority.enable and mesh.join.enable cannot both be true"
                    .to_owned(),
            });
        }
        if !self.authority.enable && !self.join.enable {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_TOPOLOGY_UNSET",
                message: "either mesh.authority.enable or mesh.join.enable must be true".to_owned(),
            });
        }

        if let Some(root_ca_pub) = &self.authority.root_ca_pub {
            validate_64_hex("mesh.authority.rootCaPub", root_ca_pub)?;
        }
        if let Some(root_ca_pub) = &self.join.root_ca_pub {
            validate_64_hex("mesh.join.rootCaPub", root_ca_pub)?;
        }
        if let Some(psk_ref) = &self.authority.cluster_psk_ref
            && !psk_ref.starts_with("nvram://")
            && !psk_ref.starts_with('/')
        {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_INLINE_SECRET_FORBIDDEN",
                message: "mesh.authority.clusterPskRef must be an 'nvram://' URI or file path, never an inline key".to_owned(),
            });
        }
        if self.join.enable && self.join.enrollment_method == EnrollmentMethod::TokenFile {
            match &self.join.token_file {
                Some(token_file) if token_file.starts_with('/') => {}
                _ => {
                    return Err(NixCfgError::SchemaInvariant {
                        code: "E_MISSING_TOKEN_FILE",
                        message: "mesh.join.tokenFile must be an absolute path when enrollmentMethod == \"token-file\"".to_owned(),
                    });
                }
            }
        }

        if self.services.venti.enable
            && (self.services.venti.arenas.is_empty() || self.services.venti.index.is_empty())
        {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_VENTI_MISSING_PARTITIONS",
                message: "services.venti.enable requires non-empty `arenas` and `index` lists"
                    .to_owned(),
            });
        }
        if !["zstd:1", "zstd:3", "zstd:9", "none"]
            .contains(&self.services.venti.compression.as_str())
        {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_INVALID_COMPRESSION",
                message: format!(
                    "services.venti.compression '{}' is not one of zstd:1, zstd:3, zstd:9, none",
                    self.services.venti.compression
                ),
            });
        }
        if self.services.fossil.enable {
            if self.services.fossil.partition.is_none() {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_FOSSIL_MISSING_PARTITION",
                    message: "services.fossil.enable requires `services.fossil.partition`"
                        .to_owned(),
                });
            }
            if self.services.fossil.venti_target == "local" && !self.services.venti.enable {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_FOSSIL_MISSING_LOCAL_VENTI",
                    message: "services.fossil.ventiTarget == \"local\" requires services.venti.enable = true".to_owned(),
                });
            }
        }

        if self.services.dmz.enroll_enable {
            if !self.authority.enable || self.authority.mode != AuthorityMode::SubordinateEnroll {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_DMZ_REQUIRES_SUBORDINATE_MODE",
                    message: "services.dmz.enroll.enable requires mesh.authority.mode = \"subordinate-enroll\"".to_owned(),
                });
            }
            let privileged = ["wheel", "compute", "storage", "gpu"];
            if self.authority.attenuated_groups.is_empty()
                || self
                    .authority
                    .attenuated_groups
                    .iter()
                    .any(|group| privileged.contains(&group.as_str()))
            {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_DMZ_PRIVILEGE_LEAK",
                    message: "DMZ subordinate-enroll authority must declare non-empty attenuatedGroups disjoint from wheel/compute/storage/gpu".to_owned(),
                });
            }
        }

        for kernel_param in &self.kernel_params {
            if kernel_param.len() > 96 {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_ARGV_LIMIT_128B",
                    message: format!(
                        "boot.kernelParams entry '{kernel_param}' exceeds 96-byte safe ceiling"
                    ),
                });
            }
        }

        validate_package_invariants(
            &self.initrd.packages,
            &self.environment.system_packages,
            &self.environment.source_trees,
            self.initrd.profile,
            self.services.fossil.enable,
        )?;

        r9_desktop_config::validate(&self.services.desktop.settings.to_raw())
            .map_err(desktop_invariant)?;

        Ok(())
    }

    /// Compact, lexicographically key-sorted JSON matching `builtins.toJSON`
    /// of `config.system.build.normalizedSpec` in the host Nix module.
    pub fn to_canonical_json(&self) -> String {
        let groups_kv: Vec<String> = self
            .authority
            .groups
            .iter()
            .map(|(name, bit)| format!("{}:{bit}", json_str(name)))
            .collect();

        let authority_json = format!(
            "{{\"activeSigningKid\":{},\"attenuatedGroups\":{},\"clusterPskRef\":{},\"enable\":{},\"fleetNodesDir\":{},\"groups\":{{{}}},\"mode\":{},\"rootCaPub\":{}}}",
            self.authority.active_signing_kid,
            json_str_list(&self.authority.attenuated_groups),
            json_opt_str(&self.authority.cluster_psk_ref),
            self.authority.enable,
            json_opt_str(&self.authority.fleet_nodes_dir),
            groups_kv.join(","),
            json_str(self.authority.mode.as_str()),
            json_opt_str(&self.authority.root_ca_pub),
        );

        let join_json = format!(
            "{{\"authorityEndpoints\":{},\"bundleFile\":{},\"enable\":{},\"enrollmentMethod\":{},\"requestedGroups\":{},\"rootCaPub\":{},\"tokenFile\":{}}}",
            json_str_list(&self.join.authority_endpoints),
            json_opt_str(&self.join.bundle_file),
            self.join.enable,
            json_str(self.join.enrollment_method.as_str()),
            json_str_list(&self.join.requested_groups),
            json_opt_str(&self.join.root_ca_pub),
            json_opt_str(&self.join.token_file),
        );

        let services = &self.services;
        let audio_json = format!(
            "{{\"enable\":{},\"exportSink\":{},\"instance\":{}}}",
            services.audio.enable,
            services.audio.export_sink,
            json_str(&services.audio.instance),
        );
        let cpu_json = format!(
            "{{\"enable\":{},\"exportRoot\":{},\"migrationEnable\":{},\"requiredGroups\":{}}}",
            services.cpu.enable,
            json_str(&services.cpu.export_root),
            services.cpu.migration_enable,
            json_str_list(&services.cpu.required_groups),
        );
        let desktop_json = json_value(&desktop_normalized(&services.desktop));
        let dmz_json = format!(
            "{{\"edgeEnable\":{},\"enrollEnable\":{},\"webEnable\":{}}}",
            services.dmz.edge_enable, services.dmz.enroll_enable, services.dmz.web_enable,
        );
        let fossil_json = format!(
            "{{\"enable\":{},\"listenAddr\":{},\"partition\":{},\"snapshotInterval\":{},\"ventiTarget\":{}}}",
            services.fossil.enable,
            json_str(&services.fossil.listen_addr),
            json_opt_str(&services.fossil.partition),
            json_str(&services.fossil.snapshot_interval),
            json_str(&services.fossil.venti_target),
        );
        let gpu_json = format!(
            "{{\"enable\":{},\"headless\":{},\"inferDaemon\":{},\"requiredGroups\":{}}}",
            services.gpu.enable,
            services.gpu.headless,
            services.gpu.infer_daemon,
            json_str_list(&services.gpu.required_groups),
        );
        let r9sl_json = format!(
            "{{\"enable\":{},\"memoryMiB\":{},\"seamlessWayland\":{},\"vcpus\":{}}}",
            services.r9sl.enable,
            services.r9sl.memory_mib,
            services.r9sl.seamless_wayland,
            services.r9sl.vcpus,
        );
        let venti_json = format!(
            "{{\"arenas\":{},\"beaconTags\":{},\"compression\":{},\"enable\":{},\"index\":{},\"listenAddr\":{}}}",
            json_str_list(&services.venti.arenas),
            json_str_list(&services.venti.beacon_tags),
            json_str(&services.venti.compression),
            services.venti.enable,
            json_str_list(&services.venti.index),
            json_str(&services.venti.listen_addr),
        );

        let services_json = format!(
            "{{\"audio\":{audio_json},\"cpu\":{cpu_json},\"desktop\":{desktop_json},\"dmz\":{dmz_json},\"fossil\":{fossil_json},\"gpu\":{gpu_json},\"r9sl\":{r9sl_json},\"venti\":{venti_json}}}"
        );
        let boot_json = format!(
            "{{\"initrd\":{{\"packages\":{},\"profile\":{}}}}}",
            json_str_list(&self.initrd.packages),
            json_str(self.initrd.profile.as_str()),
        );
        let environment_json = format!(
            "{{\"sourceTrees\":{},\"systemPackages\":{}}}",
            json_str_list(&self.environment.source_trees),
            json_str_list(&self.environment.system_packages),
        );

        format!(
            "{{\"arch\":{},\"authority\":{authority_json},\"autoUpgrade\":{},\"boot\":{boot_json},\"domain\":{},\"environment\":{environment_json},\"join\":{join_json},\"kernelParams\":{},\"nvramPartition\":{},\"pkgIndex\":{},\"requireNoLegacy\":{},\"rootfsScore\":{},\"services\":{services_json},\"stateVersion\":{},\"sysname\":{},\"unlockPolicy\":{}}}",
            json_str(self.arch.as_str()),
            self.auto_upgrade,
            json_str(&self.domain),
            json_str_list(&self.kernel_params),
            json_str(&self.nvram_partition),
            json_opt_str(&self.pkg_index),
            self.require_no_legacy,
            json_opt_str(&self.rootfs_score),
            json_str(&self.state_version),
            json_str(&self.sysname),
            json_str(self.unlock_policy.as_str()),
        )
    }
}

fn normalize_packages(values: &mut Vec<String>) {
    values.sort();
    values.dedup();
}

fn validate_package_invariants(
    initrd: &[String],
    system_packages: &[String],
    source_trees: &[String],
    profile: InitrdProfile,
    fossil_enable: bool,
) -> Result<(), NixCfgError> {
    if initrd
        .iter()
        .chain(system_packages)
        .chain(source_trees)
        .any(|name| !crate::pkgs::has_package(name))
    {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_UNKNOWN_PKG",
            message: "package name not found in r9pkgs catalog".to_owned(),
        });
    }
    if initrd.iter().any(|name| {
        !crate::pkgs::allowed_in_layer(name, "initrd")
            && !(profile == InitrdProfile::Install && name == "r9-rebuild")
    }) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_INITRD_FORBIDDEN_PKG",
            message: "boot.initrd.packages entry is not permitted in the initrd layer".to_owned(),
        });
    }
    if source_trees.iter().any(|name| !crate::pkgs::allowed_in_layer(name, "source")) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_SOURCE_TREE_INVALID_PKG",
            message: "environment.sourceTrees entry is not a source-layer package".to_owned(),
        });
    }
    let has_boot = initrd.iter().any(|name| name == "boot");
    let has_fossilsrv = initrd.iter().any(|name| name == "fossilsrv");
    if !has_boot || (fossil_enable && profile == InitrdProfile::Local && !has_fossilsrv) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_INITRD_MISSING_BOOT",
            message: "boot.initrd.packages must include boot and, for the local profile with fossil enabled, fossilsrv".to_owned(),
        });
    }
    Ok(())
}

fn parse_groups(
    authority_map: &BTreeMap<String, AnnotatedValue>,
) -> Result<BTreeMap<String, u8>, NixCfgError> {
    let mut groups = default_group_registry();
    match authority_map.get("groups") {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => {}
        Some(AnnotatedValue { value: NixValue::Attrs(map), .. }) => {
            groups.clear();
            for (name, annotated) in map {
                let NixValue::Int(bit) = &annotated.value else {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("mesh.authority.groups.{name}"),
                        expected: "int (0..63)",
                        found: annotated.value.type_name().to_owned(),
                        span: Some(annotated.span.clone()),
                    });
                };
                if !(0..=63).contains(bit) {
                    return Err(NixCfgError::SchemaInvariant {
                        code: "E_GROUP_BIT_RANGE",
                        message: format!("group '{name}' bit index {bit} out of 0..=63 range"),
                    });
                }
                groups.insert(name.clone(), *bit as u8);
            }
        }
        Some(annotated) => {
            return Err(NixCfgError::TypeMismatch {
                attr_path: "mesh.authority.groups".to_owned(),
                expected: "attrset of bit indices (0..63)",
                found: annotated.value.type_name().to_owned(),
                span: Some(annotated.span.clone()),
            });
        }
    }
    Ok(groups)
}

fn desktop_invariant(error: DesktopError) -> NixCfgError {
    NixCfgError::SchemaInvariant {
        code: error.code(),
        message: format!("services.desktop.{}: {}", error.path, error.detail),
    }
}

fn opt_null_str(value: &Option<String>) -> NixValue {
    value.clone().map_or(NixValue::Null, NixValue::Str)
}

/// Every customization leaf as `(path relative to services.desktop, value)`,
/// in option-tree order; unset nullable leaves are `Null`.
pub fn desktop_customization_leaves(raw: &RawDesktopSettings) -> Vec<(String, NixValue)> {
    let int = NixValue::Int;
    let s = |text: &str| NixValue::Str(text.to_owned());
    let mut leaves = vec![
        ("background.image".to_owned(), opt_null_str(&raw.background_image)),
        ("background.fit".to_owned(), s(&raw.background_fit)),
        ("background.color".to_owned(), opt_null_str(&raw.background_color)),
        ("theme.preset".to_owned(), s(&raw.theme_preset)),
    ];
    for role in ColorRole::ALL {
        leaves.push((
            format!("theme.colors.{}", role.key()),
            opt_null_str(&raw.theme_colors.get(role).cloned()),
        ));
    }
    leaves.extend([
        ("theme.borderWidth".to_owned(), int(raw.theme_border_width)),
        ("effects.dropShadow.enable".to_owned(), NixValue::Bool(raw.shadow_enable)),
        ("effects.dropShadow.offsetX".to_owned(), int(raw.shadow_offset_x)),
        ("effects.dropShadow.offsetY".to_owned(), int(raw.shadow_offset_y)),
        ("effects.dropShadow.radius".to_owned(), int(raw.shadow_radius)),
        ("effects.dropShadow.spread".to_owned(), int(raw.shadow_spread)),
        ("effects.dropShadow.color".to_owned(), s(&raw.shadow_color)),
        ("effects.dropShadow.opacity".to_owned(), int(raw.shadow_opacity)),
        ("effects.windowOpacity.focused".to_owned(), int(raw.opacity_focused)),
        ("effects.windowOpacity.unfocused".to_owned(), int(raw.opacity_unfocused)),
        ("shell.font.source".to_owned(), s(&raw.font_source)),
        ("shell.font.family".to_owned(), s(&raw.font_family)),
        ("shell.font.path".to_owned(), opt_null_str(&raw.font_path)),
        ("shell.font.scale".to_owned(), int(raw.font_scale)),
        ("shell.font.size".to_owned(), int(raw.font_size)),
        ("shell.font.lineSpacing".to_owned(), int(raw.font_line_spacing)),
        ("shell.font.padding".to_owned(), int(raw.font_padding)),
        ("shell.font.weight".to_owned(), s(&raw.font_weight)),
        ("shell.font.antialias".to_owned(), NixValue::Bool(raw.font_antialias)),
        (
            "input.mouse.bindings".to_owned(),
            NixValue::List(raw.mouse_bindings.iter().map(|b| s(b)).collect()),
        ),
        ("input.mouse.chordWindowMs".to_owned(), int(raw.chord_window_ms)),
        ("input.mouse.chordSlopPx".to_owned(), int(raw.chord_slop_px)),
        (
            "input.scroll.linesPerStep".to_owned(),
            match &raw.scroll_lines_per_step {
                RawScrollStep::Int(n) => int(*n),
                RawScrollStep::Str(text) => s(text),
            },
        ),
        ("input.scroll.invert".to_owned(), NixValue::Bool(raw.scroll_invert)),
        ("input.scroll.followsPointer".to_owned(), NixValue::Bool(raw.scroll_follows_pointer)),
        ("input.scroll.wheel.enable".to_owned(), NixValue::Bool(raw.scroll_wheel_enable)),
    ]);
    leaves
}

fn insert_dotted(map: &mut BTreeMap<String, AnnotatedValue>, path: &[&str], value: NixValue) {
    let span = || SourceSpan::synthetic("<normalized>");
    if let [leaf] = path {
        map.insert((*leaf).to_owned(), AnnotatedValue { value, span: span() });
        return;
    }
    let entry = map.entry(path[0].to_owned()).or_insert_with(|| AnnotatedValue {
        value: NixValue::Attrs(BTreeMap::new()),
        span: span(),
    });
    if let NixValue::Attrs(child) = &mut entry.value {
        insert_dotted(child, &path[1..], value);
    }
}

/// The desktop object of `normalizedSpec`: legacy flattened fields plus the
/// nested customization groups with raw values.
fn desktop_normalized(desktop: &DesktopRole) -> NixValue {
    let mut map = BTreeMap::new();
    let flat = [
        (
            "autoLaunch",
            NixValue::List(desktop.auto_launch.iter().cloned().map(NixValue::Str).collect()),
        ),
        ("enable", NixValue::Bool(desktop.enable)),
        ("exportRemoteRio", NixValue::Bool(desktop.export_remote_rio)),
        ("localWorkspaces", NixValue::Int(desktop.local_workspaces.into())),
        ("vdbarEnable", NixValue::Bool(desktop.vdbar_enable)),
    ];
    for (key, value) in flat {
        insert_dotted(&mut map, &[key], value);
    }
    for (path, value) in desktop_customization_leaves(&desktop.settings.to_raw()) {
        insert_dotted(&mut map, &path.split('.').collect::<Vec<_>>(), value);
    }
    NixValue::Attrs(map)
}

struct DesktopReader<'a>(&'a BTreeMap<String, AnnotatedValue>);

impl DesktopReader<'_> {
    fn get(&self, path: &str) -> Result<Option<&AnnotatedValue>, NixCfgError> {
        let mut map = self.0;
        let segments: Vec<&str> = path.split('.').collect();
        for (index, segment) in segments.iter().enumerate() {
            let Some(annotated) = map.get(*segment) else { return Ok(None) };
            if index + 1 == segments.len() {
                return Ok(Some(annotated));
            }
            match &annotated.value {
                NixValue::Attrs(child) => map = child,
                other => {
                    return Err(desktop_type_error(
                        &segments[..=index].join("."),
                        "attrset",
                        other,
                        annotated,
                    ));
                }
            }
        }
        Ok(None)
    }

    fn typed<T>(
        &self,
        path: &str,
        expected: &'static str,
        default: T,
        convert: impl Fn(&NixValue) -> Option<T>,
    ) -> Result<T, NixCfgError> {
        match self.get(path)? {
            None => Ok(default),
            Some(annotated) => convert(&annotated.value)
                .ok_or_else(|| desktop_type_error(path, expected, &annotated.value, annotated)),
        }
    }

    fn string(&self, path: &str, default: &str) -> Result<String, NixCfgError> {
        self.typed(path, "string", default.to_owned(), |value| match value {
            NixValue::Str(text) => Some(text.clone()),
            _ => None,
        })
    }

    fn null_or_string(&self, path: &str) -> Result<Option<String>, NixCfgError> {
        self.typed(path, "null or string", None, |value| match value {
            NixValue::Null => Some(None),
            NixValue::Str(text) => Some(Some(text.clone())),
            _ => None,
        })
    }

    fn int(&self, path: &str, default: i64) -> Result<i64, NixCfgError> {
        self.typed(path, "int", default, |value| match value {
            NixValue::Int(number) => Some(*number),
            _ => None,
        })
    }

    fn boolean(&self, path: &str, default: bool) -> Result<bool, NixCfgError> {
        self.typed(path, "bool", default, |value| match value {
            NixValue::Bool(flag) => Some(*flag),
            _ => None,
        })
    }

    fn string_list(&self, path: &str) -> Result<Vec<String>, NixCfgError> {
        self.typed(path, "list of strings", Vec::new(), |value| match value {
            NixValue::List(items) => items
                .iter()
                .map(|item| match item {
                    NixValue::Str(text) => Some(text.clone()),
                    _ => None,
                })
                .collect(),
            _ => None,
        })
    }

    fn int_or_string(
        &self,
        path: &str,
        default: RawScrollStep,
    ) -> Result<RawScrollStep, NixCfgError> {
        self.typed(path, "int or string", default, |value| match value {
            NixValue::Int(number) => Some(RawScrollStep::Int(*number)),
            NixValue::Str(text) => Some(RawScrollStep::Str(text.clone())),
            _ => None,
        })
    }
}

fn desktop_type_error(
    path: &str,
    expected: &'static str,
    found: &NixValue,
    annotated: &AnnotatedValue,
) -> NixCfgError {
    NixCfgError::TypeMismatch {
        attr_path: format!("services.desktop.{path}"),
        expected,
        found: found.type_name().to_owned(),
        span: Some(annotated.span.clone()),
    }
}

/// Typed projection of the evaluated customization tree.  Every type is
/// checked here, before `validate` performs any range or unsigned checks.
pub fn project_desktop_settings(
    desktop: &BTreeMap<String, AnnotatedValue>,
) -> Result<RawDesktopSettings, NixCfgError> {
    let d = DesktopReader(desktop);
    let def = RawDesktopSettings::default();
    let mut theme_colors = BTreeMap::new();
    for role in ColorRole::ALL {
        if let Some(color) = d.null_or_string(&format!("theme.colors.{}", role.key()))? {
            theme_colors.insert(*role, color);
        }
    }
    Ok(RawDesktopSettings {
        background_image: d.null_or_string("background.image")?,
        background_fit: d.string("background.fit", &def.background_fit)?,
        background_color: d.null_or_string("background.color")?,
        theme_preset: d.string("theme.preset", &def.theme_preset)?,
        theme_colors,
        theme_border_width: d.int("theme.borderWidth", def.theme_border_width)?,
        shadow_enable: d.boolean("effects.dropShadow.enable", def.shadow_enable)?,
        shadow_offset_x: d.int("effects.dropShadow.offsetX", def.shadow_offset_x)?,
        shadow_offset_y: d.int("effects.dropShadow.offsetY", def.shadow_offset_y)?,
        shadow_radius: d.int("effects.dropShadow.radius", def.shadow_radius)?,
        shadow_spread: d.int("effects.dropShadow.spread", def.shadow_spread)?,
        shadow_color: d.string("effects.dropShadow.color", &def.shadow_color)?,
        shadow_opacity: d.int("effects.dropShadow.opacity", def.shadow_opacity)?,
        opacity_focused: d.int("effects.windowOpacity.focused", def.opacity_focused)?,
        opacity_unfocused: d.int("effects.windowOpacity.unfocused", def.opacity_unfocused)?,
        font_source: d.string("shell.font.source", &def.font_source)?,
        font_family: d.string("shell.font.family", &def.font_family)?,
        font_path: d.null_or_string("shell.font.path")?,
        font_scale: d.int("shell.font.scale", def.font_scale)?,
        font_size: d.int("shell.font.size", def.font_size)?,
        font_line_spacing: d.int("shell.font.lineSpacing", def.font_line_spacing)?,
        font_padding: d.int("shell.font.padding", def.font_padding)?,
        font_weight: d.string("shell.font.weight", &def.font_weight)?,
        font_antialias: d.boolean("shell.font.antialias", def.font_antialias)?,
        mouse_bindings: d.string_list("input.mouse.bindings")?,
        chord_window_ms: d.int("input.mouse.chordWindowMs", def.chord_window_ms)?,
        chord_slop_px: d.int("input.mouse.chordSlopPx", def.chord_slop_px)?,
        scroll_lines_per_step: d
            .int_or_string("input.scroll.linesPerStep", def.scroll_lines_per_step.clone())?,
        scroll_invert: d.boolean("input.scroll.invert", def.scroll_invert)?,
        scroll_follows_pointer: d
            .boolean("input.scroll.followsPointer", def.scroll_follows_pointer)?,
        scroll_wheel_enable: d.boolean("input.scroll.wheel.enable", def.scroll_wheel_enable)?,
    })
}

fn default_group_registry() -> BTreeMap<String, u8> {
    let mut groups = BTreeMap::new();
    groups.insert("wheel".to_owned(), 0);
    groups.insert("compute".to_owned(), 1);
    groups.insert("storage".to_owned(), 2);
    groups.insert("gpu".to_owned(), 3);
    groups.insert("members".to_owned(), 4);
    groups
}

fn validate_64_hex(attr_path: &'static str, value: &str) -> Result<(), NixCfgError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_INVALID_ED25519_PUB_HEX",
            message: format!(
                "{attr_path} must be exactly 64 hex characters (32-byte Ed25519 pubkey)"
            ),
        });
    }
    Ok(())
}

fn get_submap(
    parent: &BTreeMap<String, AnnotatedValue>,
    key: &str,
) -> Result<BTreeMap<String, AnnotatedValue>, NixCfgError> {
    match parent.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(BTreeMap::new()),
        Some(AnnotatedValue { value: NixValue::Attrs(map), .. }) => Ok(map.clone()),
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: key.to_owned(),
            expected: "attrset",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn req_str(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<String, NixCfgError> {
    opt_str(map, full_path, key)?.ok_or_else(|| NixCfgError::TypeMismatch {
        attr_path: full_path.to_owned(),
        expected: "non-null string",
        found: "unset".to_owned(),
        span: None,
    })
}

fn opt_str(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<String>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Str(value), .. }) => Ok(Some(value.clone())),
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "string",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn opt_path_or_str(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<String>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Str(value) | NixValue::Path(value), .. }) => {
            Ok(Some(value.clone()))
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "path or string",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn opt_bool(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<bool>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Bool(flag), .. }) => Ok(Some(*flag)),
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "bool",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn opt_u32(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<u32>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Int(number), span }) => {
            u32::try_from(*number).map(Some).map_err(|_| NixCfgError::TypeMismatch {
                attr_path: full_path.to_owned(),
                expected: "u32",
                found: format!("int({number})"),
                span: Some(span.clone()),
            })
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "int",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn opt_str_list(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<Vec<String>>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::List(items), span }) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    NixValue::Str(value) => out.push(value.clone()),
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: full_path.to_owned(),
                            expected: "list of strings",
                            found: other.type_name().to_owned(),
                            span: Some(span.clone()),
                        });
                    }
                }
            }
            Ok(Some(out))
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "list",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn opt_path_list(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<Vec<String>>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::List(items), span }) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    NixValue::Str(value) | NixValue::Path(value) => out.push(value.clone()),
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: full_path.to_owned(),
                            expected: "list of paths",
                            found: other.type_name().to_owned(),
                            span: Some(span.clone()),
                        });
                    }
                }
            }
            Ok(Some(out))
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "list",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn json_str(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn json_value(value: &NixValue) -> String {
    match value {
        NixValue::Bool(flag) => flag.to_string(),
        NixValue::Int(number) => number.to_string(),
        NixValue::Str(text) | NixValue::Path(text) => json_str(text),
        NixValue::List(items) => {
            format!("[{}]", items.iter().map(json_value).collect::<Vec<_>>().join(","))
        }
        // BTreeMap<String, _> iterates keys in bytewise order, like builtins.toJSON.
        NixValue::Attrs(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, child)| format!("{}:{}", json_str(key), json_value(&child.value)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => "null".to_owned(),
    }
}

fn json_opt_str(value: &Option<String>) -> String {
    match value {
        Some(value) => json_str(value),
        None => "null".to_owned(),
    }
}

fn json_str_list(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|value| json_str(value)).collect();
    format!("[{}]", items.join(","))
}

#[cfg(test)]
mod node_spec_tests {
    use super::*;
    use crate::imports::MemoryLoader;
    use crate::merge::ModuleFixpoint;

    fn loader(files: &[(&str, &str)]) -> MemoryLoader {
        let mut loader = MemoryLoader::new();
        for (path, contents) in files {
            loader.insert(*path, *contents);
        }
        loader
    }

    fn spec(files: &[(&str, &str)]) -> NodeSpec {
        let loader = loader(files);
        let mut fixpoint =
            ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64")
                .expect("load closure");
        let root = fixpoint.evaluate_all().expect("evaluate");
        NodeSpec::from_evaluated_nix(&root, "x86_64").expect("node spec")
    }

    fn spec_err(files: &[(&str, &str)]) -> NixCfgError {
        let loader = loader(files);
        let mut fixpoint =
            match ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64") {
                Ok(fixpoint) => fixpoint,
                Err(err) => return err,
            };
        let root = match fixpoint.evaluate_all() {
            Ok(root) => root,
            Err(err) => return err,
        };
        NodeSpec::from_evaluated_nix(&root, "x86_64").expect_err("must fail")
    }

    fn valid_authority(body: &str) -> String {
        format!(
            r#"
            {{ ... }}:
            {{
              networking.sysname = "node";
              networking.domain = "acme.r9";
              mesh.authority.enable = true;
              system.stateVersion = "2026.12";
              {body}
            }}
            "#
        )
    }

    fn valid_join(body: &str) -> String {
        format!(
            r#"
            {{ ... }}:
            {{
              networking.sysname = "node";
              networking.domain = "acme.r9";
              mesh.join.enable = true;
              system.stateVersion = "2026.12";
              {body}
            }}
            "#
        )
    }

    fn expect_code(err: NixCfgError, code: &'static str) {
        match err {
            NixCfgError::SchemaInvariant { code: actual, .. } => assert_eq!(actual, code),
            other => panic!("expected [{code}], got {other:?}"),
        }
    }

    #[test]
    fn scenario_1a_seed_authority_deserializes() {
        let node = spec(&[(
            "/cfg/r9/configuration.nix",
            r#"
            { ... }:
            {
              networking.sysname = "da01";
              networking.domain = "acme.r9";
              mesh.authority = {
                enable = true;
                mode = "company-seed";
                rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
                clusterPskRef = "nvram://acme.r9/cluster-psk";
                fleetNodesDir = "/cfg/fleet/nodes";
              };
              system.stateVersion = "2026.12";
            }
            "#,
        )]);
        assert_eq!(node.sysname, "da01");
        assert_eq!(node.domain, "acme.r9");
        assert!(node.authority.enable);
        assert_eq!(node.authority.mode, AuthorityMode::CompanySeed);
        assert_eq!(node.authority.active_signing_kid, 2);
        assert_eq!(node.unlock_policy, UnlockPolicy::DualOperator);
        assert_eq!(node.authority.groups.len(), 5);
        assert!(node.services.gpu.headless);
        assert!(!node.services.audio.enable);
    }

    #[test]
    fn scenario_1b_standalone_deserializes_with_dynamic_defaults() {
        let node = spec(&[(
            "/cfg/r9/configuration.nix",
            r#"
            { ... }:
            {
              networking = { sysname = "desk"; domain = "glenda.r9"; };
              mesh.authority = {
                enable = true;
                mode = "standalone";
                rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
              };
              services.venti = {
                enable = true;
                arenas = [ "/dev/nvme0n1/arenas0" ];
                index = [ "/dev/nvme0n1/isect0" ];
              };
              services.fossil = {
                enable = true;
                partition = "/dev/nvme0n1/fossil";
              };
              services.cpu.enable = true;
              services.gpu.enable = true;
              services.desktop.enable = true;
              services.r9sl.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        )]);
        assert_eq!(node.sysname, "desk");
        assert_eq!(node.authority.mode, AuthorityMode::Standalone);
        assert_eq!(node.authority.active_signing_kid, 1);
        assert_eq!(node.unlock_policy, UnlockPolicy::Passphrase);
        assert!(node.services.venti.enable);
        assert!(node.services.fossil.enable);
        assert_eq!(node.services.fossil.venti_target, "local");
        assert!(!node.services.gpu.headless);
        assert!(node.services.audio.enable);
        assert_eq!(node.services.audio.instance, "desk");
    }

    #[test]
    fn scenario_2_join_gpu_uses_profile_and_mk_if() {
        let node = spec(&[
            (
                "/cfg/r9/profiles/datacenter-common.nix",
                r#"
                { config, lib, ... }:
                {
                  networking.domain = lib.mkDefault "acme.r9";
                  boot.kernelParams = [ "console=0" ];
                  services.gpu = lib.mkIf config.services.cpu.enable {
                    enable = lib.mkDefault true;
                    requiredGroups = [ "gpu" ];
                  };
                  system.stateVersion = "2026.12";
                }
                "#,
            ),
            (
                "/cfg/r9/configuration.nix",
                r#"
                { ... }:
                let slot = 4;
                in
                {
                  imports = [ ./profiles/datacenter-common.nix ];
                  networking.sysname = "gpu0${toString slot}";
                  boot.kernelParams = [ "baud=115200" ];
                  system.autoUpgrade.enable = true;
                  mesh.join = {
                    enable = true;
                    authorityEndpoints = [ "10.20.0.2:564" ];
                    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
                    enrollmentMethod = "token-file";
                    tokenFile = "/tmp/bootstrap.r9tok";
                    requestedGroups = [ "compute" "storage" "gpu" ];
                  };
                  services.venti = {
                    enable = true;
                    arenas = [ "/dev/nvme0n1/arenas0" ];
                    index = [ "/dev/nvme0n1/isect0" ];
                    beacon.tags = [ "blake3" "zstd" "tier=nvme" ];
                  };
                  services.cpu.enable = true;
                }
                "#,
            ),
        ]);
        assert_eq!(node.sysname, "gpu04");
        assert_eq!(node.domain, "acme.r9");
        assert!(node.join.enable);
        assert!(!node.authority.enable);
        assert_eq!(node.unlock_policy, UnlockPolicy::PlatformSeed);
        assert_eq!(node.kernel_params, vec!["console=0".to_owned(), "baud=115200".to_owned()]);
        assert!(node.services.gpu.enable);
        assert!(node.services.gpu.headless);
        assert_eq!(
            node.services.venti.beacon_tags,
            vec!["blake3".to_owned(), "zstd".to_owned(), "tier=nvme".to_owned()]
        );
        assert!(node.auto_upgrade);
    }

    #[test]
    fn missing_required_state_version_is_a_type_error() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            r#"{ ... }: { networking.sysname = "node"; networking.domain = "acme.r9"; mesh.authority.enable = true; }"#,
        )]);
        assert!(
            matches!(err, NixCfgError::TypeMismatch { attr_path, .. } if attr_path == "system.stateVersion")
        );
    }

    #[test]
    fn wrong_sysname_type_is_a_type_error() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            r#"{ ... }: { networking.sysname = 42; networking.domain = "acme.r9"; mesh.authority.enable = true; system.stateVersion = "v"; }"#,
        )]);
        assert!(matches!(err, NixCfgError::TypeMismatch { .. }));
    }

    #[test]
    fn invalid_sysname_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            r#"{ ... }: { networking.sysname = "Bad_Name"; networking.domain = "acme.r9"; mesh.authority.enable = true; system.stateVersion = "v"; }"#,
        )]);
        expect_code(err, "E_INVALID_SYSNAME");
    }

    #[test]
    fn topology_conflict_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority("mesh.join.enable = true;"),
        )]);
        expect_code(err, "E_TOPOLOGY_CONFLICT");
    }

    #[test]
    fn unset_topology_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            r#"{ ... }: { networking.sysname = "node"; networking.domain = "acme.r9"; system.stateVersion = "v"; }"#,
        )]);
        expect_code(err, "E_TOPOLOGY_UNSET");
    }

    #[test]
    fn malformed_authority_public_key_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(r#"mesh.authority.rootCaPub = "abcd";"#),
        )]);
        expect_code(err, "E_INVALID_ED25519_PUB_HEX");
    }

    #[test]
    fn inline_authority_psk_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(
                r#"
                mesh.authority.mode = "company-seed";
                mesh.authority.clusterPskRef = "deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567";
                "#,
            ),
        )]);
        expect_code(err, "E_INLINE_SECRET_FORBIDDEN");
    }

    #[test]
    fn token_file_enrollment_requires_an_absolute_path() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_join(
                r#"
                mesh.join.enrollmentMethod = "token-file";
                "#,
            ),
        )]);
        expect_code(err, "E_MISSING_TOKEN_FILE");
    }

    #[test]
    fn venti_requires_arenas_and_index() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority("services.venti.enable = true;"),
        )]);
        expect_code(err, "E_VENTI_MISSING_PARTITIONS");
    }

    #[test]
    fn fossil_requires_a_partition() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority("services.fossil.enable = true;"),
        )]);
        expect_code(err, "E_FOSSIL_MISSING_PARTITION");
    }

    #[test]
    fn fossil_local_target_requires_local_venti() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(
                r#"
                services.fossil = {
                  enable = true;
                  partition = "/dev/sdC0/fossil";
                  ventiTarget = "local";
                };
                services.venti.enable = false;
                "#,
            ),
        )]);
        expect_code(err, "E_FOSSIL_MISSING_LOCAL_VENTI");
    }

    #[test]
    fn dmz_enrollment_requires_subordinate_authority_mode() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority("services.dmz.enroll.enable = true;"),
        )]);
        expect_code(err, "E_DMZ_REQUIRES_SUBORDINATE_MODE");
    }

    #[test]
    fn dmz_privilege_leak_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(
                r#"
                mesh.authority.mode = "subordinate-enroll";
                mesh.authority.attenuatedGroups = [ "members" "wheel" ];
                services.dmz.enroll.enable = true;
                "#,
            ),
        )]);
        expect_code(err, "E_DMZ_PRIVILEGE_LEAK");
    }

    #[test]
    fn kernel_params_have_a_96_byte_safe_ceiling() {
        let long = "x".repeat(97);
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(&format!(r#"boot.kernelParams = [ "{long}" ];"#)),
        )]);
        expect_code(err, "E_ARGV_LIMIT_128B");
    }

    #[test]
    fn group_bit_indices_are_in_range() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority("mesh.authority.groups = { wheel = 64; };"),
        )]);
        expect_code(err, "E_GROUP_BIT_RANGE");
    }

    #[test]
    fn invalid_compression_enum_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(
                r#"
                services.venti = {
                  enable = true;
                  arenas = [ "/dev/a" ];
                  index = [ "/dev/i" ];
                  compression = "lz4";
                };
                "#,
            ),
        )]);
        expect_code(err, "E_INVALID_COMPRESSION");
    }

    #[test]
    fn invalid_topology_enums_are_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(r#"mesh.authority.mode = "bogus";"#),
        )]);
        expect_code(err, "E_INVALID_AUTH_MODE");

        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_join(r#"mesh.join.enrollmentMethod = "bogus";"#),
        )]);
        expect_code(err, "E_INVALID_ENROLL_METHOD");

        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(r#"boot.nvram.unlockPolicy = "bogus";"#),
        )]);
        expect_code(err, "E_INVALID_UNLOCK_POLICY");
    }

    #[test]
    fn invalid_architecture_is_rejected() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(r#"system.arch = "riscv64";"#),
        )]);
        expect_code(err, "E_INVALID_ARCH");
    }

    #[test]
    fn canonical_json_is_deterministic_and_has_sorted_keys() {
        let node = spec(&[("/cfg/r9/configuration.nix", &valid_authority(""))]);
        let first = node.to_canonical_json();
        let second = node.to_canonical_json();
        assert_eq!(first, second);
        assert!(first.starts_with(r#"{"arch":"x86_64","authority":"#));
        assert!(first.contains(r#""autoUpgrade":false"#));
        assert!(
            first.contains(r#""groups":{"compute":1,"gpu":3,"members":4,"storage":2,"wheel":0}"#)
        );
        assert!(first.contains(r#""stateVersion":"2026.12""#));
        assert!(first.contains(r#""unlockPolicy":"passphrase""#));
    }

    #[test]
    fn canonical_json_escapes_nix_compatible_strings() {
        let mut node = spec(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority_with_domain(r#"networking.domain = "a\"b\\c\td";"#),
        )]);
        node.state_version = "v\u{1}".to_owned();
        let json = node.to_canonical_json();
        assert!(json.contains(r#""domain":"a\"b\\c\td""#));
        assert!(json.contains(r#""stateVersion":"v\u0001""#));
    }

    fn valid_authority_with_domain(domain_line: &str) -> String {
        format!(
            r#"
            {{ ... }}:
            {{
              networking.sysname = "node";
              {domain_line}
              mesh.authority.enable = true;
              system.stateVersion = "2026.12";
            }}
            "#
        )
    }
}
