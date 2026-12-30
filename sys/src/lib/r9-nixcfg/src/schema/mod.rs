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

mod boot_storage;
mod desktop_apps;
mod hardware;
mod network_time;
mod programs_users;
mod security_mesh;

pub use self::boot_storage::{
    BootActivationSpec, BootDebugSpec, BootDisksSpec, BootInitrdSpec, BootLoaderSpec, BootRootSpec,
    BootService, BootSwapSpec, DiskPartitionSpec, FossilRole, InitrdProfile, UnlockPolicy, VentiRole,
};
pub use self::desktop_apps::{
    AudioMuxSpec, AudioRole, ChatSpec, DESKTOP_CUSTOMIZATION_GROUPS, DesktopBarSpec,
    DesktopFbconsSpec, DesktopPlumberSpec, DesktopRole, GpuRole, R9SlRole, UpasImapSpec,
    UpasSpec, WebfsSpec, desktop_customization_leaves, project_desktop_settings,
    project_startup_windows,
};
use self::desktop_apps::{
    desktop_invariant, desktop_normalized, validate_audio_mux, validate_webfs,
};
pub use self::hardware::{
    AudioDriversSpec, BusDriversSpec, DisplayDriversSpec, HardwareDriversSpec, HardwareSpec,
    IrqDriversSpec, MediaDriversSpec, NetworkDriversSpec, SerialDriversSpec, SocDriversSpec,
    StorageDriversSpec, VirtDriversSpec,
};
pub use self::network_time::{EnvironmentSpec, Ipv4Config, NetworkInterfaceSpec};
pub use self::programs_users::{
    CharacterModuleSpec, CmdDurationModuleSpec, DirectoryModuleSpec, Gfx05Spec,
    GitBranchModuleSpec, GitSpec, GitStatusModuleSpec, HostnameModuleSpec, JobsModuleSpec,
    MemoryUsageModuleSpec, NixShellModuleSpec, PrincipalSpec, ProgramsSpec, R9GenerationModuleSpec,
    R9MeshModuleSpec, RcAutosuggestSpec, RcColorsSpec, RcCompletionsSpec, RcHistorySpec, RcSpec,
    RcSyntaxHighlightSpec, RustModuleSpec, StarshipEntrySpec, StarshipEntryValue,
    StarshipModulesSpec, StarshipSettingsSpec, StarshipSpec, StatusModuleSpec, TimeModuleSpec,
    ToolchainSpec, UserSpec, UsernameModuleSpec, UsersSpec,
};
pub use self::security_mesh::{
    AuthorityMode, AuthoritySpec, CpuRole, CrlsyncSpec, DiscoverSpec, DmzRoles, EnrollsrvSpec,
    EnrollmentMethod, FactotumSpec, IdentityServicesSpec, JoinSpec,
    MigrationMode, MigrationSpec, RbacSpec, REXEC_EXECUTABLE, REXEC_SERVICE, RexecSpec, RoadsSpec,
    SecuritySpec,
};
pub use crate::rbac_quota::{RbacQuotaSpec, extract_mesh_rbac};

use self::boot_storage::{
    BOOT, FOSSIL, VENTI, default_boot_root_method_for, default_loader_firmware,
    validate_boot_debug_smp, validate_boot_root, validate_fossil_storage, validate_hook_name,
    validate_hook_reference, validate_venti_budget_mib,
};
use self::desktop_apps::{AUDIO, CHAT, DESKTOP, GPU, R9SL, UPAS, WEBFS};
use self::hardware::{
    HARDWARE, default_platform, extract_hardware, hardware_json,
};
use self::network_time::{
    ENVIRONMENT, NETWORKING, TIME, validate_env_var_name, validate_namespace_line,
    validate_timezone,
};
use self::programs_users::{
    PROGRAMS, USERS, default_user_home, gfx05_json, project_rc, project_starship, rc_json,
    starship_json, validate_git, validate_rc, validate_starship, validate_users,
};
use self::security_mesh::{
    AUTHORITY, CC_AGENT, CPU, CRLSYNC, DISCOVER, DMZ, ENROLLSRV, JOIN, REXEC, ROADS, SECURITY,
    extract_discover, extract_identity_services, extract_migration, extract_rexec, extract_security,
    validate_discover, validate_identity_services, validate_migration, validate_rexec,
    validate_security,
};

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
    ListOfAttrs,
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
    SharedMountsDefault,
    Arch,
    HardwarePlatform,
    AuthoritySigningKid,
    UnlockPolicy,
    VentiTarget,
    GpuHeadless,
    AudioEnable,
    AudioMuxEnable,
    AudioInstance,
    R9slKernel,
    InitrdPackages,
    SystemPackages,
    SourceTrees,
    BootRootMethod,
    BootLoaderFirmware,
    BootKernelProfile,
    EnrollsrvEnable,
    CrlsyncEnable,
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

const SERVICES: OptionNode = group(&[
    ("venti", VENTI),
    ("fossil", FOSSIL),
    ("cpu", CPU),
    ("rexec", REXEC),
    ("gpu", GPU),
    ("desktop", DESKTOP),
    ("audio", AUDIO),
    ("r9sl", R9SL),
    ("dmz", DMZ),
    ("ccAgent", CC_AGENT),
    ("roads", ROADS),
    ("enrollsrv", ENROLLSRV),
    ("crlsync", CRLSYNC),
    ("webfs", WEBFS),
    ("upas", UPAS),
    ("chat", CHAT),
]);

const SYSTEM_AUTO_UPGRADE: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("allowReboot", leaf(LeafType::Bool, DefaultRule::Bool(false))),
]);

const SYSTEM: OptionNode = group(&[
    ("stateVersion", leaf(LeafType::Str, DefaultRule::None)),
    ("arch", leaf(LeafType::Enum(&["x86_64", "amd64", "aarch64", "arm64", "riscv64"]), DefaultRule::Arch)),
    ("rootfsScore", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("pkgIndex", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("pkgIndexPubkey", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("activationScripts", leaf(LeafType::AttrsOfStr, DefaultRule::EmptyAttrs)),
    ("activationContinueOnError", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("autoUpgrade", SYSTEM_AUTO_UPGRADE),
]);

const MESH_RBAC: OptionNode = group(&[
    ("policySeq", leaf(LeafType::Str, DefaultRule::Str("0"))),
    ("groupCeiling", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("groupClaims", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("quotaProfiles", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("roles", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("scopes", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("federation", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("principalOverrides", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
]);

const MESH: OptionNode = group(&[
    ("authority", AUTHORITY),
    ("join", JOIN),
    ("discover", DISCOVER),
    ("rbac", MESH_RBAC),
]);

pub const OPTION_ROOT: OptionNode = group(&[
    ("system", SYSTEM),
    ("hardware", HARDWARE),
    ("boot", BOOT),
    ("environment", ENVIRONMENT),
    ("networking", NETWORKING),
    ("time", TIME),
    ("mesh", MESH),
    ("security", SECURITY),
    ("programs", PROGRAMS),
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
        "riscv64" => Some("riscv64"),
        _ => None,
    }
}

/// The kernel profile `boot.kernelProfile` names unless a node names one.
pub fn default_kernel_profile(arch: &str) -> &'static str {
    boot_storage::default_kernel_profile(arch)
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
        DefaultRule::SharedMountsDefault => Some(default_shared_mounts(&span)),
        DefaultRule::Arch => Some(NixValue::Str(default_arch.to_owned())),
        DefaultRule::AuthoritySigningKid
        | DefaultRule::HardwarePlatform
        | DefaultRule::UnlockPolicy
        | DefaultRule::VentiTarget
        | DefaultRule::GpuHeadless
        | DefaultRule::AudioEnable
        | DefaultRule::AudioMuxEnable
        | DefaultRule::AudioInstance
        | DefaultRule::R9slKernel
        | DefaultRule::InitrdPackages
        | DefaultRule::SystemPackages
        | DefaultRule::SourceTrees
        | DefaultRule::BootRootMethod
        | DefaultRule::BootLoaderFirmware
        | DefaultRule::BootKernelProfile
        | DefaultRule::EnrollsrvEnable
        | DefaultRule::CrlsyncEnable => None,
    };
    if let Some(value) = static_value {
        return Ok(value);
    }

    match rule {
        DefaultRule::HardwarePlatform => {
            let arch = resolve_str(fixpoint, budget, &["system", "arch"], &span)?;
            let normalized =
                normalize_arch(&arch).ok_or_else(|| NixCfgError::SchemaInvariant {
                    code: "E_INVALID_ARCH",
                    message: format!(
                        "unsupported system.arch '{arch}' (expected x86_64, aarch64 or riscv64)"
                    ),
                })?;
            Ok(NixValue::Str(default_platform(normalized).to_owned()))
        }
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
        DefaultRule::AudioMuxEnable => {
            let audio = resolve_bool(fixpoint, budget, &["services", "audio", "enable"], &span)?;
            Ok(NixValue::Bool(audio))
        }
        DefaultRule::BootRootMethod => {
            let enabled =
                resolve_bool(fixpoint, budget, &["services", "fossil", "enable"], &span)?;
            let partition = resolve_opt_str(
                fixpoint,
                budget,
                &["services", "fossil", "partition"],
                &span,
            )?;
            Ok(NixValue::Str(
                default_boot_root_method_for(enabled, partition.is_some()).to_owned(),
            ))
        }
        DefaultRule::BootLoaderFirmware => {
            let arch = resolve_str(fixpoint, budget, &["system", "arch"], &span)?;
            Ok(NixValue::Str(default_loader_firmware(&arch).to_owned()))
        }
        DefaultRule::BootKernelProfile => {
            let arch = resolve_str(fixpoint, budget, &["system", "arch"], &span)?;
            Ok(NixValue::Str(default_kernel_profile(&arch).to_owned()))
        }
        DefaultRule::EnrollsrvEnable => {
            let enroll = resolve_bool(
                fixpoint,
                budget,
                &["services", "dmz", "enroll", "enable"],
                &span,
            )?;
            Ok(NixValue::Bool(enroll))
        }
        DefaultRule::CrlsyncEnable => {
            let join = resolve_bool(fixpoint, budget, &["mesh", "join", "enable"], &span)?;
            Ok(NixValue::Bool(join))
        }
        DefaultRule::AudioInstance => {
            let sysname = resolve_str(fixpoint, budget, &["networking", "sysname"], &span)?;
            Ok(NixValue::Str(sysname))
        }
        DefaultRule::R9slKernel => {
            let arch = resolve_str(fixpoint, budget, &["system", "arch"], &span)?;
            let normalized = normalize_arch(&arch).ok_or_else(|| NixCfgError::SchemaInvariant {
                code: "E_INVALID_ARCH",
                message: format!("unsupported system.arch '{arch}' (expected x86_64, aarch64 or riscv64)"),
            })?;
            Ok(NixValue::Str(
                match normalized {
                    "aarch64" | "riscv64" => "/boot/linux/Image",
                    _ => "/boot/linux/bzImage",
                }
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
            let gpu_enable = resolve_bool(fixpoint, budget, &["services", "gpu", "enable"], &span)?;
            let gpu_infer_daemon = resolve_bool(
                fixpoint,
                budget,
                &["services", "gpu", "inferDaemon", "enable"],
                &span,
            )?;
            let cc_agent =
                resolve_str(fixpoint, budget, &["services", "ccAgent", "enable"], &span)?;
            let rexec_enable =
                resolve_bool(fixpoint, budget, &["services", "rexec", "enable"], &span)?;
            let selection = crate::pkgs::RoleAutoWire {
                cpu: resolve_bool(fixpoint, budget, &["services", "cpu", "enable"], &span)?,
                cpu_migration: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "cpu", "migration", "enable"],
                    &span,
                )?,
                gpu: gpu_enable,
                gpu_infer: gpu_enable && gpu_infer_daemon,
                venti: resolve_bool(fixpoint, budget, &["services", "venti", "enable"], &span)?,
                fossil: resolve_bool(fixpoint, budget, &["services", "fossil", "enable"], &span)?,
                desktop: resolve_bool(fixpoint, budget, &["services", "desktop", "enable"], &span)?,
                desktop_plumber: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "desktop", "plumber", "enable"],
                    &span,
                )?,
                desktop_export_rio: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "desktop", "exportRemoteRio"],
                    &span,
                )?,
                roads: resolve_bool(fixpoint, budget, &["services", "roads", "enable"], &span)?,
                enrollsrv: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "enrollsrv", "enable"],
                    &span,
                )?,
                crlsync: resolve_bool(fixpoint, budget, &["services", "crlsync", "enable"], &span)?,
                webfs: resolve_bool(fixpoint, budget, &["services", "webfs", "enable"], &span)?,
                upas: resolve_bool(fixpoint, budget, &["services", "upas", "enable"], &span)?,
                desktop_bar: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "desktop", "bar", "enable"],
                    &span,
                )?,
                desktop_fbcons: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "desktop", "fbcons", "enable"],
                    &span,
                )?,
                audio_export_sink: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "audio", "exportSink"],
                    &span,
                )?,
                audio_mux: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "audio", "mux", "enable"],
                    &span,
                )?,
                chat: resolve_bool(fixpoint, budget, &["services", "chat", "enable"], &span)?,
                r9sl: resolve_bool(fixpoint, budget, &["services", "r9sl", "enable"], &span)?,
                cc_agent_always: cc_agent == "always",
                auto_upgrade: resolve_bool(
                    fixpoint,
                    budget,
                    &["system", "autoUpgrade", "enable"],
                    &span,
                )?,
                discover: resolve_bool(fixpoint, budget, &["mesh", "discover", "enable"], &span)?,
                mesh_authority: resolve_bool(
                    fixpoint,
                    budget,
                    &["mesh", "authority", "enable"],
                    &span,
                )?,
                dmz_web: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "dmz", "web", "enable"],
                    &span,
                )?,
                dmz_enroll: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "dmz", "enroll", "enable"],
                    &span,
                )?,
                dmz_edge: resolve_bool(
                    fixpoint,
                    budget,
                    &["services", "dmz", "edge", "enable"],
                    &span,
                )?,
                git: resolve_bool(fixpoint, budget, &["programs", "git", "enable"], &span)?,
                starship: resolve_bool(
                    fixpoint,
                    budget,
                    &["programs", "starship", "enable"],
                    &span,
                )?,
                gfx05: resolve_bool(fixpoint, budget, &["programs", "gfx05", "enable"], &span)?,
                user_packages: resolve_user_packages(fixpoint, budget, &span)?,
            };
            packages
                .extend(crate::pkgs::role_system_packages_with_rexec(&selection, rexec_enable));
            Ok(NixValue::List(packages.into_iter().map(NixValue::Str).collect()))
        }
        DefaultRule::SourceTrees => {
            let desktop =
                resolve_bool(fixpoint, budget, &["services", "desktop", "enable"], &span)?;
            let font_source = resolve_str(
                fixpoint,
                budget,
                &["services", "desktop", "shell", "font", "source"],
                &span,
            )?;
            let starship = resolve_bool(
                fixpoint,
                budget,
                &["programs", "starship", "enable"],
                &span,
            )?;
            let trees =
                crate::pkgs::role_source_trees(desktop, font_source == "ttf", starship);
            Ok(NixValue::List(trees.into_iter().map(NixValue::Str).collect()))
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

fn resolve_opt_str(
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    path: &[&str],
    span: &SourceSpan,
) -> Result<Option<String>, NixCfgError> {
    let path: Vec<String> = path.iter().map(|segment| (*segment).to_owned()).collect();
    let value = fixpoint.resolve_config_path(&path, span, budget)?;
    let value = force_value(value, fixpoint, budget, 0)?;
    match value {
        NixValue::Null => Ok(None),
        NixValue::Str(text) | NixValue::Path(text) => Ok(Some(text)),
        other => Err(NixCfgError::TypeMismatch {
            attr_path: path.join("."),
            expected: "null or string",
            found: other.type_name().to_owned(),
            span: Some(span.clone()),
        }),
    }
}

fn resolve_user_packages(
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    span: &SourceSpan,
) -> Result<Vec<String>, NixCfgError> {
    let path = vec!["users".to_owned(), "users".to_owned()];
    let value = fixpoint.resolve_config_path(&path, span, budget)?;
    let value = force_value(value, fixpoint, budget, 0)?;
    let mut out = Vec::new();
    let NixValue::Attrs(users) = value else {
        return Ok(out);
    };
    for user in users.values() {
        let user = force_value(user.value.clone(), fixpoint, budget, 0)?;
        let NixValue::Attrs(map) = user else { continue };
        let Some(packages) = map.get("packages") else { continue };
        let packages = force_value(packages.value.clone(), fixpoint, budget, 0)?;
        let NixValue::List(items) = packages else { continue };
        for item in items {
            if let NixValue::Str(name) = force_value(item, fixpoint, budget, 0)? {
                out.push(name);
            }
        }
    }
    Ok(out)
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
        assert_eq!(normalize_arch("riscv64"), Some("riscv64"));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
    Riscv64,
}

impl Arch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::Riscv64 => "riscv64",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "x86_64" | "amd64" => Some(Self::X86_64),
            "aarch64" | "arm64" => Some(Self::Aarch64),
            "riscv64" => Some(Self::Riscv64),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRoles {
    pub venti: VentiRole,
    pub fossil: FossilRole,
    pub cpu: CpuRole,
    pub rexec: RexecSpec,
    pub gpu: GpuRole,
    pub desktop: DesktopRole,
    pub audio: AudioRole,
    pub r9sl: R9SlRole,
    pub dmz: DmzRoles,
    pub roads: RoadsSpec,
    pub enrollsrv: EnrollsrvSpec,
    pub crlsync: CrlsyncSpec,
    pub webfs: WebfsSpec,
    pub upas: UpasSpec,
    pub chat: ChatSpec,
    pub cc_agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeSpec {
    pub state_version: String,
    pub arch: Arch,
    pub hardware: HardwareSpec,
    pub rootfs_score: Option<String>,
    pub auto_upgrade: bool,
    pub auto_upgrade_allow_reboot: bool,
    pub sysname: String,
    pub domain: String,
    pub require_no_legacy: bool,
    pub nvram_partition: String,
    pub unlock_policy: UnlockPolicy,
    pub kernel_params: Vec<String>,
    pub boot_activation: BootActivationSpec,
    /// `system.activationScripts`: an rc script by name, run in name order.
    pub activation_scripts: BTreeMap<String, String>,
    /// `system.activationContinueOnError`: the hooks a failure of which
    /// does not stop the activation.
    pub activation_continue_on_error: Vec<String>,
    pub boot_loader: BootLoaderSpec,
    pub boot_root: BootRootSpec,
    pub boot_swap: BootSwapSpec,
    pub boot_debug: BootDebugSpec,
    pub disks_devices: BootDisksSpec,
    pub initrd: BootInitrdSpec,
    pub environment: EnvironmentSpec,
    pub interfaces: BTreeMap<String, NetworkInterfaceSpec>,
    pub nameservers: Vec<String>,
    pub dhcp_enable: bool,
    pub ipv6_slaac: bool,
    pub ndb_extra_lines: Vec<String>,
    pub time_zone: String,
    pub ntp_enable: bool,
    pub ntp_servers: Vec<String>,
    pub pkg_index: Option<String>,
    pub pkg_index_pubkey: Option<String>,
    pub authority: AuthoritySpec,
    pub join: JoinSpec,
    pub discover: DiscoverSpec,
    pub rbac: RbacQuotaSpec,
    pub security: SecuritySpec,
    pub programs: ProgramsSpec,
    pub users: UsersSpec,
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
        let time = get_submap(top, "time")?;
        let mesh = get_submap(top, "mesh")?;
        let services = get_submap(top, "services")?;
        let programs_map = get_submap(top, "programs")?;
        let users_map = get_submap(top, "users")?;

        let state_version = req_str(&system, "system.stateVersion", "stateVersion")?;
        let arch_str =
            opt_str(&system, "system.arch", "arch")?.unwrap_or_else(|| default_arch.to_owned());
        let arch = Arch::parse(&arch_str).ok_or_else(|| NixCfgError::SchemaInvariant {
            code: "E_INVALID_ARCH",
            message: format!("unsupported system.arch '{arch_str}' (expected x86_64, aarch64 or riscv64)"),
        })?;
        let hardware = extract_hardware(top, arch)?;
        let rootfs_score = opt_str(&system, "system.rootfsScore", "rootfsScore")?;
        let pkg_index = opt_str(&system, "system.pkgIndex", "pkgIndex")?;
        let pkg_index_pubkey =
            opt_str(&system, "system.pkgIndexPubkey", "pkgIndexPubkey")?;
        let auto_upgrade_map = get_submap(&system, "autoUpgrade")?;
        let auto_upgrade =
            opt_bool(&auto_upgrade_map, "system.autoUpgrade.enable", "enable")?.unwrap_or(false);
        let auto_upgrade_allow_reboot = opt_bool(
            &auto_upgrade_map,
            "system.autoUpgrade.allowReboot",
            "allowReboot",
        )?
        .unwrap_or(false);

        let sysname = req_str(&networking, "networking.sysname", "sysname")?;
        let domain = req_str(&networking, "networking.domain", "domain")?;
        let require_no_legacy =
            opt_bool(&networking, "networking.requireNoLegacy", "requireNoLegacy")?.unwrap_or(true);
        let nameservers =
            opt_str_list(&networking, "networking.nameservers", "nameservers")?.unwrap_or_default();
        let dhcp_map = get_submap(&networking, "dhcp")?;
        let dhcp_enable =
            opt_bool(&dhcp_map, "networking.dhcp.enable", "enable")?.unwrap_or(false);
        let ipv6_map = get_submap(&networking, "ipv6")?;
        let ipv6_slaac = opt_bool(&ipv6_map, "networking.ipv6.slaac", "slaac")?.unwrap_or(true);
        let ndb_map = get_submap(&networking, "ndb")?;
        let ndb_extra_lines =
            opt_str_list(&ndb_map, "networking.ndb.extraLines", "extraLines")?.unwrap_or_default();
        let interfaces_map = get_submap(&networking, "interfaces")?;
        let mut interfaces = BTreeMap::new();
        for (name, annotated) in &interfaces_map {
            let NixValue::Attrs(iface) = &annotated.value else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("networking.interfaces.{name}"),
                    expected: "attrset",
                    found: annotated.value.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                });
            };
            let mac = opt_str(iface, &format!("networking.interfaces.{name}.mac"), "mac")?;
            let ipv4 = match iface.get("ipv4") {
                None | Some(AnnotatedValue { value: NixValue::Null, .. }) => {
                    Ipv4Config::Mode("dhcp".to_owned())
                }
                Some(AnnotatedValue { value: NixValue::Str(mode), .. }) => {
                    Ipv4Config::Mode(mode.clone())
                }
                Some(AnnotatedValue { value: NixValue::Attrs(cidr), .. }) => Ipv4Config::Cidr {
                    address: req_str(
                        cidr,
                        &format!("networking.interfaces.{name}.ipv4.address"),
                        "address",
                    )?,
                    gateway: opt_str(
                        cidr,
                        &format!("networking.interfaces.{name}.ipv4.gateway"),
                        "gateway",
                    )?,
                },
                Some(annotated) => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("networking.interfaces.{name}.ipv4"),
                        expected: "enum string or static CIDR attrset",
                        found: annotated.value.type_name().to_owned(),
                        span: Some(annotated.span.clone()),
                    });
                }
            };
            let ipv6_link_local = opt_bool(
                iface,
                &format!("networking.interfaces.{name}.ipv6LinkLocal"),
                "ipv6LinkLocal",
            )?
            .unwrap_or(true);
            let mesh_role = opt_str(
                iface,
                &format!("networking.interfaces.{name}.meshRole"),
                "meshRole",
            )?
            .unwrap_or_else(|| "internal".to_owned());
            interfaces
                .insert(name.clone(), NetworkInterfaceSpec { mac, ipv4, ipv6_link_local, mesh_role });
        }

        let time_zone =
            opt_str(&time, "time.timeZone", "timeZone")?.unwrap_or_else(|| "UTC".to_owned());
        let ntp_map = get_submap(&time, "ntp")?;
        let ntp_enable = opt_bool(&ntp_map, "time.ntp.enable", "enable")?.unwrap_or(true);
        let ntp_servers =
            opt_str_list(&ntp_map, "time.ntp.servers", "servers")?.unwrap_or_default();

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
        let crl_validity_hours =
            opt_u32(&authority_map, "mesh.authority.crlValidityHours", "crlValidityHours")?
                .unwrap_or(168);
        let fleet_nodes_dir =
            opt_path_or_str(&authority_map, "mesh.authority.fleetNodesDir", "fleetNodesDir")?;
        if let Some(annotated) = authority_map.get("groups") {
            return Err(NixCfgError::UnknownOption {
                attr_path: "mesh.authority.groups".to_owned(),
                span: Some(annotated.span.clone()),
            });
        }
        let attenuated_groups =
            opt_str_list(&authority_map, "mesh.authority.attenuatedGroups", "attenuatedGroups")?
                .unwrap_or_default();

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

        let discover = extract_discover(root)?;
        let rbac = extract_mesh_rbac(&mesh)?;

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

        let pre_activation_commands = opt_str_list(
            &boot,
            "boot.preActivationCommands",
            "preActivationCommands",
        )?
        .unwrap_or_default();
        let post_boot_commands =
            opt_str_list(&boot, "boot.postBootCommands", "postBootCommands")?.unwrap_or_default();
        let kernel_profile = opt_str(&boot, "boot.kernelProfile", "kernelProfile")?
            .unwrap_or_else(|| default_kernel_profile(arch.as_str()).to_owned());
        let service_str =
            opt_str(&boot, "boot.service", "service")?.unwrap_or_else(|| "terminal".to_owned());
        let service = BootService::parse(&service_str).ok_or_else(|| NixCfgError::TypeMismatch {
            attr_path: "boot.service".to_owned(),
            expected: "enum string (terminal, cpu)",
            found: format!("string({service_str})"),
            span: None,
        })?;
        let boot_activation = BootActivationSpec {
            pre_activation_commands,
            post_boot_commands,
            kernel_profile,
            service,
        };

        let loader_map = get_submap(&boot, "loader")?;
        let firmware_default = match arch {
            Arch::Aarch64 => "virt",
            Arch::X86_64 => "uefi",
            Arch::Riscv64 => "opensbi",
        };
        let boot_loader = BootLoaderSpec {
            partition: opt_str(&loader_map, "boot.loader.partition", "partition")?
                .unwrap_or_else(|| "/dev/sdC0/9fat".to_owned()),
            max_generations: opt_u32(&loader_map, "boot.loader.maxGenerations", "maxGenerations")?
                .unwrap_or(10),
            firmware: opt_str(&loader_map, "boot.loader.firmware", "firmware")?
                .unwrap_or_else(|| firmware_default.to_owned()),
        };

        let root_map = get_submap(&boot, "root")?;
        let fossil_map_pre = get_submap(&services, "fossil")?;
        let fossil_enable_pre =
            opt_bool(&fossil_map_pre, "services.fossil.enable", "enable")?.unwrap_or(false);
        let fossil_partition_pre =
            opt_path_or_str(&fossil_map_pre, "services.fossil.partition", "partition")?;
        let boot_root_method_default = if fossil_enable_pre && fossil_partition_pre.is_some() {
            "fossil"
        } else {
            "paqfs"
        };
        let boot_root = BootRootSpec {
            method: opt_str(&root_map, "boot.root.method", "method")?
                .unwrap_or_else(|| boot_root_method_default.to_owned()),
            device: opt_str(&root_map, "boot.root.device", "device")?,
            index_device: opt_str(&root_map, "boot.root.indexDevice", "indexDevice")?,
            budget_mib: opt_u32(&root_map, "boot.root.budgetMiB", "budgetMiB")?.unwrap_or(64),
        };

        let swap_map = get_submap(&boot, "swap")?;
        let boot_swap = BootSwapSpec {
            partition: opt_str(&swap_map, "boot.swap.partition", "partition")?,
            ram_tier_mib: opt_u32(&swap_map, "boot.swap.ramTierMiB", "ramTierMiB")?.unwrap_or(64),
            encrypted: opt_bool(&swap_map, "boot.swap.encrypted", "encrypted")?.unwrap_or(true),
        };

        let debug_map = get_submap(&boot, "debug")?;
        let boot_debug = BootDebugSpec {
            smp: opt_u32(&debug_map, "boot.debug.smp", "smp")?.unwrap_or(2),
            flags: opt_str_list(&debug_map, "boot.debug.flags", "flags")?.unwrap_or_default(),
            console: opt_str(&debug_map, "boot.debug.console", "console")?
                .unwrap_or_else(|| "uart".to_owned()),
            aead_loopback: opt_bool(&debug_map, "boot.debug.aeadLoopback", "aeadLoopback")?
                .unwrap_or(false),
        };

        let disks_map = get_submap(&boot, "disks")?;
        let devices_map = get_submap(&disks_map, "devices")?;
        let mut disks_devices = BTreeMap::new();
        for (disk, annotated) in &devices_map {
            let NixValue::Attrs(parts) = &annotated.value else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("boot.disks.devices.{disk}"),
                    expected: "attrset",
                    found: annotated.value.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                });
            };
            let mut part_map = BTreeMap::new();
            for (part, part_annotated) in parts {
                let NixValue::Attrs(fields) = &part_annotated.value else {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("boot.disks.devices.{disk}.{part}"),
                        expected: "attrset",
                        found: part_annotated.value.type_name().to_owned(),
                        span: Some(part_annotated.span.clone()),
                    });
                };
                let start_byte = req_u64_field(
                    fields,
                    &format!("boot.disks.devices.{disk}.{part}.startByte"),
                    "startByte",
                )?;
                let size_bytes = req_u64_field(
                    fields,
                    &format!("boot.disks.devices.{disk}.{part}.sizeBytes"),
                    "sizeBytes",
                )?;
                part_map.insert(part.clone(), DiskPartitionSpec { start_byte, size_bytes });
            }
            disks_devices.insert(disk.clone(), part_map);
        }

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
        let variables_map = get_submap(&environment, "variables")?;
        let mut variables = BTreeMap::new();
        for (key, annotated) in &variables_map {
            match &annotated.value {
                NixValue::Str(value) => {
                    variables.insert(key.clone(), value.clone());
                }
                other => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("environment.variables.{key}"),
                        expected: "string",
                        found: other.type_name().to_owned(),
                        span: Some(annotated.span.clone()),
                    });
                }
            }
        }
        let scripts_map = get_submap(&system, "activationScripts")?;
        let mut activation_scripts = BTreeMap::new();
        for (key, annotated) in &scripts_map {
            match &annotated.value {
                NixValue::Str(value) => {
                    activation_scripts.insert(key.clone(), value.clone());
                }
                other => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("system.activationScripts.{key}"),
                        expected: "string",
                        found: other.type_name().to_owned(),
                        span: Some(annotated.span.clone()),
                    });
                }
            }
        }
        let activation_continue_on_error = opt_str_list(
            &system,
            "system.activationContinueOnError",
            "activationContinueOnError",
        )?
        .unwrap_or_default();
        let namespace_map = get_submap(&environment, "namespace")?;
        let namespace_extra_binds = opt_str_list(
            &namespace_map,
            "environment.namespace.extraBinds",
            "extraBinds",
        )?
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
            bloom_mib: opt_u32(&venti_map, "services.venti.bloomMiB", "bloomMiB")?.unwrap_or(256),
            compression: opt_str(&venti_map, "services.venti.compression", "compression")?
                .unwrap_or_else(|| "zstd:3".to_owned()),
            budget_mib: opt_u32(&venti_map, "services.venti.budgetMiB", "budgetMiB")?.unwrap_or(64),
            gc_interval: opt_str(&venti_map, "services.venti.gcInterval", "gcInterval")?
                .unwrap_or_else(|| "24h".to_owned()),
            trim_enable: opt_bool(&venti_map, "services.venti.trimEnable", "trimEnable")?
                .unwrap_or(true),
            beacon_enable: opt_bool(&venti_beacon, "services.venti.beacon.enable", "enable")?
                .unwrap_or(true),
            beacon_instance: opt_str(&venti_beacon, "services.venti.beacon.instance", "instance")?
                .unwrap_or_else(|| "main".to_owned()),
            beacon_required_groups: opt_str_list(
                &venti_beacon,
                "services.venti.beacon.requiredGroups",
                "requiredGroups",
            )?
            .unwrap_or_default(),
            beacon_tags: opt_str_list(&venti_beacon, "services.venti.beacon.tags", "tags")?
                .unwrap_or_else(|| vec!["blake3".to_owned(), "zstd".to_owned()]),
        };

        let fossil_map = get_submap(&services, "fossil")?;
        let fossil_enable =
            opt_bool(&fossil_map, "services.fossil.enable", "enable")?.unwrap_or(false);
        let fossil_beacon = get_submap(&fossil_map, "beacon")?;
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
            index_partition: opt_path_or_str(
                &fossil_map,
                "services.fossil.indexPartition",
                "indexPartition",
            )?,
            budget_mib: opt_u32(&fossil_map, "services.fossil.budgetMiB", "budgetMiB")?
                .unwrap_or(64),
            rbac_policy: opt_str(&fossil_map, "services.fossil.rbacPolicy", "rbacPolicy")?,
            rbac_key: opt_str(&fossil_map, "services.fossil.rbacKey", "rbacKey")?,
            ctl_path: opt_str(&fossil_map, "services.fossil.ctlPath", "ctlPath")?
                .unwrap_or_else(|| "/adm/ctl".to_owned()),
            beacon_enable: opt_bool(&fossil_beacon, "services.fossil.beacon.enable", "enable")?
                .unwrap_or(true),
            beacon_instance: opt_str(&fossil_beacon, "services.fossil.beacon.instance", "instance")?
                .unwrap_or_else(|| "main".to_owned()),
            beacon_required_groups: opt_str_list(
                &fossil_beacon,
                "services.fossil.beacon.requiredGroups",
                "requiredGroups",
            )?
            .unwrap_or_default(),
            beacon_tags: opt_str_list(&fossil_beacon, "services.fossil.beacon.tags", "tags")?
                .unwrap_or_else(|| vec!["qtleased".to_owned(), "bulkpage".to_owned()]),
        };

        let cpu_map = get_submap(&services, "cpu")?;
        let migration = extract_migration(root)?;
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
            migration_enable: migration.enable,
            migration,
        };
        let rexec = extract_rexec(root)?;

        let desktop_map = get_submap(&services, "desktop")?;
        let desktop_enable =
            opt_bool(&desktop_map, "services.desktop.enable", "enable")?.unwrap_or(false);
        let vdbar_map = get_submap(&desktop_map, "vdbar")?;
        let desktop_raw = project_desktop_settings(&desktop_map)?;
        let desktop_checked = r9_desktop_config::validate(&desktop_raw);
        let startup_windows = project_startup_windows(&desktop_map)?;
        // When settings fail, spec.validate_invariants must see no startup
        // windows so the settings error (rows 1-24) is reported first.
        let startup_windows_for_spec =
            if desktop_checked.is_ok() { startup_windows } else { Vec::new() };
        let bar_map = get_submap(&desktop_map, "bar")?;
        let plumber_map = get_submap(&desktop_map, "plumber")?;
        let fbcons_map = get_submap(&desktop_map, "fbcons")?;
        let desktop = DesktopRole {
            enable: desktop_enable,
            window_manager: opt_str(
                &desktop_map,
                "services.desktop.windowManager",
                "windowManager",
            )?
            .unwrap_or_else(|| "rio-gpui".to_owned()),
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
            bar: DesktopBarSpec {
                enable: opt_bool(&bar_map, "services.desktop.bar.enable", "enable")?
                    .unwrap_or(false),
                position: opt_str(&bar_map, "services.desktop.bar.position", "position")?
                    .unwrap_or_else(|| "br".to_owned()),
                separator: opt_str(&bar_map, "services.desktop.bar.separator", "separator")?
                    .unwrap_or_else(|| " | ".to_owned()),
                width: opt_u32(&bar_map, "services.desktop.bar.width", "width")?.unwrap_or(0),
                date_format: opt_str(&bar_map, "services.desktop.bar.dateFormat", "dateFormat")?
                    .unwrap_or_else(|| "%Y-%m-%d %H:%M".to_owned()),
                show_sysstat: opt_bool(
                    &bar_map,
                    "services.desktop.bar.showSysstat",
                    "showSysstat",
                )?
                .unwrap_or(true),
                show_swap: opt_bool(&bar_map, "services.desktop.bar.showSwap", "showSwap")?
                    .unwrap_or(true),
            },
            plumber: DesktopPlumberSpec {
                enable_r9_enroll: opt_bool(
                    &plumber_map,
                    "services.desktop.plumber.enableR9Enroll",
                    "enableR9Enroll",
                )?
                .unwrap_or(true),
                enable: opt_bool(&plumber_map, "services.desktop.plumber.enable", "enable")?
                    .unwrap_or(desktop_enable),
                rules_files: opt_str_list(
                    &plumber_map,
                    "services.desktop.plumber.rulesFiles",
                    "rulesFiles",
                )?
                .unwrap_or_else(|| vec!["/sys/lib/plumb/basic".to_owned()]),
                extra_rules: opt_str_list(
                    &plumber_map,
                    "services.desktop.plumber.extraRules",
                    "extraRules",
                )?
                .unwrap_or_default(),
            },
            fbcons: DesktopFbconsSpec {
                enable: opt_bool(&fbcons_map, "services.desktop.fbcons.enable", "enable")?
                    .unwrap_or(false),
                font: opt_str(&fbcons_map, "services.desktop.fbcons.font", "font")?,
            },
            settings: desktop_checked.clone().unwrap_or_default(),
            startup_windows: startup_windows_for_spec,
        };

        let gpu_map = get_submap(&services, "gpu")?;
        let gpu_infer = get_submap(&gpu_map, "inferDaemon")?;
        let gpu = GpuRole {
            enable: opt_bool(&gpu_map, "services.gpu.enable", "enable")?.unwrap_or(false),
            devices: opt_u32_list(&gpu_map, "services.gpu.devices", "devices")?
                .unwrap_or_else(|| vec![0]),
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
        let audio_enable =
            opt_bool(&audio_map, "services.audio.enable", "enable")?.unwrap_or(desktop_enable);
        let audio_mux_map = get_submap(&audio_map, "mux")?;
        let audio = AudioRole {
            enable: audio_enable,
            export_sink: opt_bool(&audio_map, "services.audio.exportSink", "exportSink")?
                .unwrap_or(false),
            instance: opt_str(&audio_map, "services.audio.instance", "instance")?
                .unwrap_or_else(|| sysname.clone()),
            hw_delay_ms: opt_u32(&audio_map, "services.audio.hwDelayMs", "hwDelayMs")?
                .unwrap_or(12),
            mux: AudioMuxSpec {
                enable: opt_bool(&audio_mux_map, "services.audio.mux.enable", "enable")?
                    .unwrap_or(audio_enable),
                sample_rate: opt_u32(
                    &audio_mux_map,
                    "services.audio.mux.sampleRate",
                    "sampleRate",
                )?
                .unwrap_or(48000),
                channels: opt_u32(&audio_mux_map, "services.audio.mux.channels", "channels")?
                    .unwrap_or(2),
                buffer_ms: opt_u32(
                    &audio_mux_map,
                    "services.audio.mux.bufferMs",
                    "bufferMs",
                )?
                .unwrap_or(20),
            },
        };

        let r9sl_map = get_submap(&services, "r9sl")?;
        let kernel_default = match arch {
            Arch::Aarch64 | Arch::Riscv64 => "/boot/linux/Image",
            Arch::X86_64 => "/boot/linux/bzImage",
        };
        let shared_mounts = if r9sl_map.contains_key("sharedMounts") {
            let mounts_map = get_submap(&r9sl_map, "sharedMounts")?;
            let mut mounts = BTreeMap::new();
            for (key, annotated) in &mounts_map {
                match &annotated.value {
                    NixValue::Str(value) => {
                        mounts.insert(key.clone(), value.clone());
                    }
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: format!("services.r9sl.sharedMounts.{key}"),
                            expected: "string",
                            found: other.type_name().to_owned(),
                            span: Some(annotated.span.clone()),
                        });
                    }
                }
            }
            mounts
        } else {
            BTreeMap::from([("r9host".to_owned(), "/usr".to_owned())])
        };
        let r9sl = R9SlRole {
            enable: opt_bool(&r9sl_map, "services.r9sl.enable", "enable")?.unwrap_or(false),
            vcpus: opt_u32(&r9sl_map, "services.r9sl.vcpus", "vcpus")?.unwrap_or(4),
            memory_mib: opt_u32(&r9sl_map, "services.r9sl.memoryMiB", "memoryMiB")?.unwrap_or(4096),
            kernel: opt_str(&r9sl_map, "services.r9sl.kernel", "kernel")?
                .unwrap_or_else(|| kernel_default.to_owned()),
            initramfs: opt_str(&r9sl_map, "services.r9sl.initramfs", "initramfs")?
                .unwrap_or_else(|| "/boot/linux/initramfs-waybridge.cpio.zst".to_owned()),
            shared_mounts,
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

        let identity = extract_identity_services(root)?;
        let security = extract_security(root)?;

        let webfs_map = get_submap(&services, "webfs")?;
        let webfs = WebfsSpec {
            enable: opt_bool(&webfs_map, "services.webfs.enable", "enable")?
                .unwrap_or(desktop_enable),
            mount_point: opt_str(&webfs_map, "services.webfs.mountPoint", "mountPoint")?
                .unwrap_or_else(|| "/mnt/web".to_owned()),
            srv_name: if webfs_map.contains_key("srvName") {
                opt_str(&webfs_map, "services.webfs.srvName", "srvName")?
            } else {
                Some("webfs".to_owned())
            },
            user_agent: opt_str(&webfs_map, "services.webfs.userAgent", "userAgent")?
                .unwrap_or_else(|| "r9-webfs/1.0".to_owned()),
            timeout_ms: opt_u32(&webfs_map, "services.webfs.timeoutMs", "timeoutMs")?
                .unwrap_or(30000),
            max_redirects: opt_u32(&webfs_map, "services.webfs.maxRedirects", "maxRedirects")?
                .unwrap_or(10),
        };
        validate_webfs(&webfs_map)?;

        let upas_map = get_submap(&services, "upas")?;
        let upas_imap_map = get_submap(&upas_map, "imap")?;
        let upas_smtp_map = get_submap(&upas_map, "smtp")?;
        let upas = UpasSpec {
            enable: opt_bool(&upas_map, "services.upas.enable", "enable")?.unwrap_or(false),
            maildir: opt_str(&upas_map, "services.upas.maildir", "maildir")?
                .unwrap_or_else(|| "/mail/box".to_owned()),
            face_dict: opt_str(&upas_map, "services.upas.faceDict", "faceDict")?
                .unwrap_or_else(|| "/lib/face/.dict".to_owned()),
            imap: UpasImapSpec {
                enable: opt_bool(&upas_imap_map, "services.upas.imap.enable", "enable")?
                    .unwrap_or(false),
                listen_addr: opt_str(
                    &upas_imap_map,
                    "services.upas.imap.listenAddr",
                    "listenAddr",
                )?
                .unwrap_or_else(|| "tcp!*!143".to_owned()),
            },
            smtp_enable: opt_bool(&upas_smtp_map, "services.upas.smtp.enable", "enable")?
                .unwrap_or(false),
        };

        let chat_map = get_submap(&services, "chat")?;
        let chat = ChatSpec {
            enable: opt_bool(&chat_map, "services.chat.enable", "enable")?.unwrap_or(false),
            srv_name: opt_str(&chat_map, "services.chat.srvName", "srvName")?
                .unwrap_or_else(|| "chat".to_owned()),
        };

        let cc_agent_map = get_submap(&services, "ccAgent")?;
        let cc_agent = opt_str(&cc_agent_map, "services.ccAgent.enable", "enable")?
            .unwrap_or_else(|| "auto".to_owned());

        validate_audio_mux(&audio_map)?;

        let git_map = get_submap(&programs_map, "git")?;
        validate_git(&git_map)?;
        let git = GitSpec {
            enable: opt_bool(&git_map, "programs.git.enable", "enable")?.unwrap_or(true),
            geometric_factor: opt_u32(&git_map, "programs.git.geometricFactor", "geometricFactor")?
                .unwrap_or(2),
            pack_cache_mib: opt_u32(&git_map, "programs.git.packCacheMiB", "packCacheMiB")?
                .unwrap_or(16),
            allow_full_repack: opt_bool(&git_map, "programs.git.allowFullRepack", "allowFullRepack")?
                .unwrap_or(false),
            default_branch: opt_str(&git_map, "programs.git.defaultBranch", "defaultBranch")?
                .unwrap_or_else(|| "main".to_owned()),
            user_name: opt_str(&git_map, "programs.git.userName", "userName")?,
            user_email: opt_str(&git_map, "programs.git.userEmail", "userEmail")?,
        };
        let toolchain_map = get_submap(&programs_map, "toolchain")?;
        let toolchain = ToolchainSpec {
            enable: opt_bool(&toolchain_map, "programs.toolchain.enable", "enable")?
                .unwrap_or(false),
            rustc_backend: opt_str(
                &toolchain_map,
                "programs.toolchain.rustcBackend",
                "rustcBackend",
            )?
            .unwrap_or_else(|| "cranelift".to_owned()),
            clang_enable: opt_bool(&toolchain_map, "programs.toolchain.clangEnable", "clangEnable")?
                .unwrap_or(false),
            apex_sysroot: opt_str(&toolchain_map, "programs.toolchain.apexSysroot", "apexSysroot")?
                .unwrap_or_else(|| "/sys/lib/apex".to_owned()),
            vendor_dir: opt_str(&toolchain_map, "programs.toolchain.vendorDir", "vendorDir")?
                .unwrap_or_else(|| "/sys/src/r9/vendor".to_owned()),
            pipe_proc_macros: opt_bool(
                &toolchain_map,
                "programs.toolchain.pipeProcMacros",
                "pipeProcMacros",
            )?
            .unwrap_or(true),
        };
        let rc_map = get_submap(&programs_map, "rc")?;
        let rc = project_rc(&rc_map)?;
        let starship_map = get_submap(&programs_map, "starship")?;
        let starship = project_starship(&starship_map)?;
        let gfx05_map = get_submap(&programs_map, "gfx05")?;
        let gfx05 = Gfx05Spec {
            enable: opt_bool(&gfx05_map, "programs.gfx05.enable", "enable")?.unwrap_or(false),
        };

        let principals_map = get_submap(&users_map, "principals")?;
        let mut principals = BTreeMap::new();
        for (name, annotated) in &principals_map {
            let NixValue::Attrs(fields) = &annotated.value else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("users.principals.{name}"),
                    expected: "attrset",
                    found: annotated.value.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                });
            };
            let uid_path = format!("users.principals.{name}.uid");
            let uid = match fields.get("uid") {
                None | Some(AnnotatedValue { value: NixValue::Null, .. }) => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: uid_path,
                        expected: "non-null canonical unsigned decimal string",
                        found: "unset".to_owned(),
                        span: None,
                    });
                }
                Some(AnnotatedValue { value: NixValue::Str(text), .. }) => {
                    if !is_canonical_uid_text(text) {
                        return Err(NixCfgError::SchemaInvariant {
                            code: "E_INVALID_UID",
                            message: format!(
                                "{uid_path} must be a canonical unsigned decimal string in 1..=18446744073709551615, got '{text}'"
                            ),
                        });
                    }
                    text.clone()
                }
                Some(annotated) => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: uid_path,
                        expected: "canonical unsigned decimal string",
                        found: annotated.value.type_name().to_owned(),
                        span: Some(annotated.span.clone()),
                    });
                }
            };
            let groups = opt_str_list(fields, &format!("users.principals.{name}.groups"), "groups")?
                .unwrap_or_default();
            let home = opt_str(fields, &format!("users.principals.{name}.home"), "home")?
                .unwrap_or_else(|| default_user_home(name));
            principals.insert(name.clone(), PrincipalSpec { uid, groups, home });
        }
        let users_entries = get_submap(&users_map, "users")?;
        validate_users(&users_entries)?;
        let mut users = BTreeMap::new();
        for (name, annotated) in &users_entries {
            let NixValue::Attrs(fields) = &annotated.value else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("users.users.{name}"),
                    expected: "attrset",
                    found: annotated.value.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                });
            };
            let home = opt_str(fields, &format!("users.users.{name}.home"), "home")?
                .unwrap_or_else(|| default_user_home(name));
            let groups = opt_str_list(fields, &format!("users.users.{name}.groups"), "groups")?
                .unwrap_or_default();
            let packages =
                opt_str_list(fields, &format!("users.users.{name}.packages"), "packages")?
                    .unwrap_or_default();
            let shell = opt_str(fields, &format!("users.users.{name}.shell"), "shell")?
                .unwrap_or_else(|| "/bin/rc".to_owned());
            let profile = opt_str(fields, &format!("users.users.{name}.profile"), "profile")?;
            users.insert(name.clone(), UserSpec { home, groups, packages, shell, profile });
        }

        let mut effective_initrd = raw_initrd_packages.clone();
        if fossil.enable {
            effective_initrd.push("fossilsrv".to_owned());
        }
        let user_packages: Vec<String> =
            users.values().flat_map(|user| user.packages.iter().cloned()).collect();
        let selection = crate::pkgs::RoleAutoWire {
            cpu: cpu.enable,
            cpu_migration: cpu.migration_enable,
            gpu: gpu.enable,
            gpu_infer: gpu.enable && gpu.infer_daemon,
            venti: venti.enable,
            fossil: fossil.enable,
            desktop: desktop.enable,
            desktop_plumber: desktop.plumber.enable,
            desktop_export_rio: desktop.export_remote_rio,
            roads: identity.roads.enable,
            enrollsrv: identity.enrollsrv.enable,
            crlsync: identity.crlsync.enable,
            webfs: webfs.enable,
            upas: upas.enable,
            desktop_bar: desktop.bar.enable,
            desktop_fbcons: desktop.fbcons.enable,
            audio_export_sink: audio.export_sink,
            audio_mux: audio.mux.enable,
            chat: chat.enable,
            r9sl: r9sl.enable,
            cc_agent_always: cc_agent == "always",
            auto_upgrade,
            discover: discover.enable,
            mesh_authority: authority_enable,
            dmz_web: dmz.web_enable,
            dmz_enroll: dmz.enroll_enable,
            dmz_edge: dmz.edge_enable,
            git: git.enable,
            starship: starship.enable,
            gfx05: gfx05.enable,
            user_packages,
        };
        let mut effective_system = raw_system_packages.clone();
        effective_system.extend(crate::pkgs::role_system_packages_with_rexec(&selection, rexec.enable));
        effective_system.extend(crate::pkgs::toolchain_system_packages(
            toolchain.enable,
            &toolchain.rustc_backend,
            toolchain.clang_enable,
        ));
        let mut effective_source_trees = raw_source_trees.clone();
        effective_source_trees.extend(crate::pkgs::role_source_trees(
            desktop.enable,
            desktop.settings.shell.font.source == r9_desktop_config::FontSource::Ttf,
            starship.enable,
        ));
        normalize_packages(&mut effective_initrd);
        normalize_packages(&mut effective_system);
        normalize_packages(&mut effective_source_trees);

        let spec = Self {
            state_version,
            arch,
            hardware,
            rootfs_score,
            auto_upgrade,
            auto_upgrade_allow_reboot,
            sysname,
            domain,
            require_no_legacy,
            nvram_partition,
            unlock_policy,
            kernel_params,
            boot_activation,
            activation_scripts,
            activation_continue_on_error,
            boot_loader,
            boot_root,
            boot_swap,
            boot_debug,
            disks_devices,
            initrd: BootInitrdSpec { profile: initrd_profile, packages: effective_initrd },
            environment: EnvironmentSpec {
                system_packages: effective_system,
                source_trees: effective_source_trees,
                variables,
                namespace_extra_binds,
            },
            interfaces,
            nameservers,
            dhcp_enable,
            ipv6_slaac,
            ndb_extra_lines,
            time_zone,
            ntp_enable,
            ntp_servers,
            pkg_index,
            pkg_index_pubkey,
            authority: AuthoritySpec {
                enable: authority_enable,
                mode,
                root_ca_pub,
                active_signing_kid,
                cluster_psk_ref,
                crl_validity_hours,
                fleet_nodes_dir,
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
            discover,
            rbac,
            security,
            programs: ProgramsSpec { git, toolchain, rc, starship, gfx05 },
            users: UsersSpec { principals, users },
            services: ServiceRoles {
                venti,
                fossil,
                cpu,
                rexec,
                gpu,
                desktop,
                audio,
                r9sl,
                dmz,
                roads: identity.roads,
                enrollsrv: identity.enrollsrv,
                crlsync: identity.crlsync,
                webfs,
                upas,
                chat,
                cc_agent,
            },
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

        validate_boot_root(
            &self.boot_root.method,
            self.boot_root.device.as_deref(),
            self.services.fossil.partition.as_deref(),
        )?;
        validate_boot_debug_smp(self.boot_debug.smp as i64)?;
        validate_venti_budget_mib(self.services.venti.budget_mib as i64)?;
        validate_fossil_storage(
            self.services.fossil.budget_mib as i64,
            self.services.fossil.rbac_policy.as_deref(),
            self.services.fossil.rbac_key.as_deref(),
            &self.services.fossil.ctl_path,
        )?;
        validate_timezone(&self.time_zone)?;
        for name in self.environment.variables.keys() {
            validate_env_var_name(name)?;
        }
        for line in &self.environment.namespace_extra_binds {
            validate_namespace_line(line)?;
        }
        for name in self.activation_scripts.keys() {
            validate_hook_name(name)?;
        }
        for reference in &self.activation_continue_on_error {
            validate_hook_reference(
                reference,
                !self.boot_activation.pre_activation_commands.is_empty(),
                !self.boot_activation.post_boot_commands.is_empty(),
                &self.activation_scripts,
            )?;
        }
        validate_discover(&self.discover)?;
        validate_security(&self.security)?;
        validate_identity_services(&IdentityServicesSpec {
            roads: self.services.roads.clone(),
            enrollsrv: self.services.enrollsrv.clone(),
            crlsync: self.services.crlsync.clone(),
        })?;
        self.hardware.validate(self.arch)?;
        validate_migration(&self.services.cpu.migration)?;
        validate_rexec(&self.services.rexec)?;
        if !(2..=16).contains(&self.programs.git.geometric_factor) {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_GIT_GEOMETRIC_FACTOR",
                message: format!(
                    "programs.git.geometricFactor {} must be 2..16",
                    self.programs.git.geometric_factor
                ),
            });
        }
        if !(1..=4096).contains(&self.programs.git.pack_cache_mib) {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_GIT_PACK_CACHE",
                message: format!(
                    "programs.git.packCacheMiB {} must be 1..4096",
                    self.programs.git.pack_cache_mib
                ),
            });
        }
        for (name, user) in &self.users.users {
            for package in &user.packages {
                if !crate::pkgs::has_package(package) {
                    return Err(NixCfgError::SchemaInvariant {
                        code: "E_UNKNOWN_PKG",
                        message: format!(
                            "users.users.{name}.packages entry '{package}' not found in r9pkgs catalog"
                        ),
                    });
                }
            }
        }
        validate_rc(&self.programs.rc)?;
        validate_starship(&self.programs.starship)?;
        if !matches!(
            self.services.desktop.bar.position.as_str(),
            "tl" | "tr" | "bl" | "br" | "t" | "b"
        ) {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_DESKTOP_BAR_POS",
                message: format!(
                    "services.desktop.bar.position '{}' must be one of tl, tr, bl, br, t, b",
                    self.services.desktop.bar.position
                ),
            });
        }
        if !(8000..=192000).contains(&self.services.audio.mux.sample_rate) {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_AUDIO_SAMPLE_RATE",
                message: format!(
                    "services.audio.mux.sampleRate {} must be 8000..192000",
                    self.services.audio.mux.sample_rate
                ),
            });
        }
        if !(1..=8).contains(&self.services.audio.mux.channels) {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_AUDIO_CHANNELS",
                message: format!(
                    "services.audio.mux.channels {} must be 1..8",
                    self.services.audio.mux.channels
                ),
            });
        }
        if self.services.webfs.max_redirects > 32 {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_WEBFS_REDIRECTS",
                message: format!(
                    "services.webfs.maxRedirects {} must be 0..32",
                    self.services.webfs.max_redirects
                ),
            });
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
        r9_desktop_config::validate_startup_windows(&self.services.desktop.startup_windows)
            .map_err(desktop_invariant)?;

        Ok(())
    }

    /// Compact, lexicographically key-sorted JSON matching `builtins.toJSON`
    /// of `config.system.build.normalizedSpec` in the host Nix module.
    /// Compact, lexicographically key-sorted JSON matching `builtins.toJSON`
    /// of `config.system.build.normalizedSpec` in the host Nix module.
    pub fn to_canonical_json(&self) -> String {
        let authority_json = json_object(vec![
            ("activeSigningKid", self.authority.active_signing_kid.to_string()),
            ("attenuatedGroups", json_str_list(&self.authority.attenuated_groups)),
            ("clusterPskRef", json_opt_str(&self.authority.cluster_psk_ref)),
            ("crlValidityHours", self.authority.crl_validity_hours.to_string()),
            ("enable", self.authority.enable.to_string()),
            ("fleetNodesDir", json_opt_str(&self.authority.fleet_nodes_dir)),
            ("mode", json_str(self.authority.mode.as_str())),
            ("rootCaPub", json_opt_str(&self.authority.root_ca_pub)),
        ]);

        let join_json = json_object(vec![
            ("authorityEndpoints", json_str_list(&self.join.authority_endpoints)),
            ("bundleFile", json_opt_str(&self.join.bundle_file)),
            ("enable", self.join.enable.to_string()),
            ("enrollmentMethod", json_str(self.join.enrollment_method.as_str())),
            ("requestedGroups", json_str_list(&self.join.requested_groups)),
            ("rootCaPub", json_opt_str(&self.join.root_ca_pub)),
            ("tokenFile", json_opt_str(&self.join.token_file)),
        ]);

        let discover_json = json_object(vec![
            ("autoMountDom", self.discover.auto_mount_dom.to_string()),
            ("deadAfterSec", self.discover.dead_after_sec.to_string()),
            ("enable", self.discover.enable.to_string()),
            ("meshScale", json_opt_str(&self.discover.mesh_scale)),
            ("softUnionMounts", self.discover.soft_union_mounts.to_string()),
            ("unhealthyAfterSec", self.discover.unhealthy_after_sec.to_string()),
        ]);
        let rbac_json = json_object(vec![
            ("federation", json_value(&self.rbac.federation)),
            ("groupCeiling", json_value(&self.rbac.group_ceiling)),
            ("groupClaims", json_value(&self.rbac.group_claims)),
            ("policySeq", json_str(&self.rbac.policy_seq)),
            ("principalOverrides", json_value(&self.rbac.principal_overrides)),
            ("quotaProfiles", json_value(&self.rbac.quota_profiles)),
            ("roles", json_value(&self.rbac.roles)),
            ("scopes", json_value(&self.rbac.scopes)),
        ]);
        let mesh_json = json_object(vec![
            ("authority", authority_json.clone()),
            ("discover", discover_json),
            ("join", join_json.clone()),
            ("rbac", rbac_json),
        ]);

        let activation_scripts_json = format!(
            "{{{}}}",
            self.activation_scripts
                .iter()
                .map(|(key, value)| format!("{}:{}", json_str(key), json_str(value)))
                .collect::<Vec<_>>()
                .join(",")
        );
        let system_json = json_object(vec![
            (
                "activationContinueOnError",
                json_str_list(&self.activation_continue_on_error),
            ),
            ("activationScripts", activation_scripts_json),
            ("arch", json_str(self.arch.as_str())),
            (
                "autoUpgrade",
                json_object(vec![
                    ("allowReboot", self.auto_upgrade_allow_reboot.to_string()),
                    ("enable", self.auto_upgrade.to_string()),
                ]),
            ),
            ("pkgIndex", json_opt_str(&self.pkg_index)),
            ("pkgIndexPubkey", json_opt_str(&self.pkg_index_pubkey)),
            ("rootfsScore", json_opt_str(&self.rootfs_score)),
            ("stateVersion", json_str(&self.state_version)),
        ]);

        let loader_json = json_object(vec![
            ("firmware", json_str(&self.boot_loader.firmware)),
            ("maxGenerations", self.boot_loader.max_generations.to_string()),
            ("partition", json_str(&self.boot_loader.partition)),
        ]);
        let root_json = json_object(vec![
            ("budgetMiB", self.boot_root.budget_mib.to_string()),
            ("device", json_opt_str(&self.boot_root.device)),
            ("indexDevice", json_opt_str(&self.boot_root.index_device)),
            ("method", json_str(&self.boot_root.method)),
        ]);
        let swap_json = json_object(vec![
            ("encrypted", self.boot_swap.encrypted.to_string()),
            ("partition", json_opt_str(&self.boot_swap.partition)),
            ("ramTierMiB", self.boot_swap.ram_tier_mib.to_string()),
        ]);
        let debug_json = json_object(vec![
            ("aeadLoopback", self.boot_debug.aead_loopback.to_string()),
            ("console", json_str(&self.boot_debug.console)),
            ("flags", json_str_list(&self.boot_debug.flags)),
            ("smp", self.boot_debug.smp.to_string()),
        ]);
        let devices_json = format!(
            "{{{}}}",
            self.disks_devices
                .iter()
                .map(|(disk, parts)| {
                    let parts_json = format!(
                        "{{{}}}",
                        parts
                            .iter()
                            .map(|(part, spec)| {
                                format!(
                                    "{}:{}",
                                    json_str(part),
                                    json_object(vec![
                                        ("sizeBytes", spec.size_bytes.to_string()),
                                        ("startByte", spec.start_byte.to_string()),
                                    ])
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                    format!("{}:{parts_json}", json_str(disk))
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let disks_json = json_object(vec![("devices", devices_json)]);
        let nvram_json = json_object(vec![
            ("partition", json_str(&self.nvram_partition)),
            ("unlockPolicy", json_str(self.unlock_policy.as_str())),
        ]);
        let initrd_json = json_object(vec![
            ("packages", json_str_list(&self.initrd.packages)),
            ("profile", json_str(self.initrd.profile.as_str())),
        ]);
        let boot_json = json_object(vec![
            ("debug", debug_json),
            ("disks", disks_json),
            ("initrd", initrd_json),
            ("kernelProfile", json_str(&self.boot_activation.kernel_profile)),
            ("loader", loader_json),
            ("nvram", nvram_json),
            (
                "postBootCommands",
                json_str_list(&self.boot_activation.post_boot_commands),
            ),
            (
                "preActivationCommands",
                json_str_list(&self.boot_activation.pre_activation_commands),
            ),
            ("root", root_json),
            ("service", json_str(self.boot_activation.service.as_str())),
            ("swap", swap_json),
        ]);

        let variables_json = format!(
            "{{{}}}",
            self.environment
                .variables
                .iter()
                .map(|(key, value)| format!("{}:{}", json_str(key), json_str(value)))
                .collect::<Vec<_>>()
                .join(",")
        );
        let environment_json = json_object(vec![
            (
                "namespace",
                json_object(vec![(
                    "extraBinds",
                    json_str_list(&self.environment.namespace_extra_binds),
                )]),
            ),
            ("sourceTrees", json_str_list(&self.environment.source_trees)),
            ("systemPackages", json_str_list(&self.environment.system_packages)),
            ("variables", variables_json),
        ]);

        let interfaces_json = format!(
            "{{{}}}",
            self.interfaces
                .iter()
                .map(|(name, iface)| {
                    let ipv4_json = match &iface.ipv4 {
                        Ipv4Config::Mode(mode) => json_str(mode),
                        Ipv4Config::Cidr { address, gateway } => json_object(vec![
                            ("address", json_str(address)),
                            ("gateway", json_opt_str(gateway)),
                        ]),
                    };
                    format!(
                        "{}:{}",
                        json_str(name),
                        json_object(vec![
                            ("ipv4", ipv4_json),
                            ("ipv6LinkLocal", iface.ipv6_link_local.to_string()),
                            ("mac", json_opt_str(&iface.mac)),
                            ("meshRole", json_str(&iface.mesh_role)),
                        ])
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let networking_json = json_object(vec![
            ("dhcp", json_object(vec![("enable", self.dhcp_enable.to_string())])),
            ("domain", json_str(&self.domain)),
            ("interfaces", interfaces_json),
            ("ipv6", json_object(vec![("slaac", self.ipv6_slaac.to_string())])),
            ("nameservers", json_str_list(&self.nameservers)),
            (
                "ndb",
                json_object(vec![("extraLines", json_str_list(&self.ndb_extra_lines))]),
            ),
            ("requireNoLegacy", self.require_no_legacy.to_string()),
            ("sysname", json_str(&self.sysname)),
        ]);

        let time_json = json_object(vec![
            (
                "ntp",
                json_object(vec![
                    ("enable", self.ntp_enable.to_string()),
                    ("servers", json_str_list(&self.ntp_servers)),
                ]),
            ),
            ("timeZone", json_str(&self.time_zone)),
        ]);

        let security_json = json_object(vec![
            (
                "factotum",
                json_object(vec![
                    ("autoReloadCrl", self.security.factotum.auto_reload_crl.to_string()),
                    ("residentProfile", json_opt_str(&self.security.factotum.resident_profile)),
                    ("supervise", self.security.factotum.supervise.to_string()),
                    ("vaultPath", json_opt_str(&self.security.factotum.vault_path)),
                ]),
            ),
            (
                "rbac",
                json_object(vec![
                    ("enable", self.security.rbac.enable.to_string()),
                    ("membershipPath", json_opt_str(&self.security.rbac.membership_path)),
                    ("policyPath", json_opt_str(&self.security.rbac.policy_path)),
                    ("trustKeyPath", json_opt_str(&self.security.rbac.trust_key_path)),
                ]),
            ),
        ]);

        let programs_json = json_object(vec![
            ("gfx05", gfx05_json(&self.programs.gfx05)),
            (
                "git",
                json_object(vec![
                    ("allowFullRepack", self.programs.git.allow_full_repack.to_string()),
                    ("defaultBranch", json_str(&self.programs.git.default_branch)),
                    ("enable", self.programs.git.enable.to_string()),
                    ("geometricFactor", self.programs.git.geometric_factor.to_string()),
                    ("packCacheMiB", self.programs.git.pack_cache_mib.to_string()),
                    ("userEmail", json_opt_str(&self.programs.git.user_email)),
                    ("userName", json_opt_str(&self.programs.git.user_name)),
                ]),
            ),
            ("rc", rc_json(&self.programs.rc)),
            ("starship", starship_json(&self.programs.starship)),
            (
                "toolchain",
                json_object(vec![
                    ("apexSysroot", json_str(&self.programs.toolchain.apex_sysroot)),
                    ("clangEnable", self.programs.toolchain.clang_enable.to_string()),
                    ("enable", self.programs.toolchain.enable.to_string()),
                    ("pipeProcMacros", self.programs.toolchain.pipe_proc_macros.to_string()),
                    ("rustcBackend", json_str(&self.programs.toolchain.rustc_backend)),
                    ("vendorDir", json_str(&self.programs.toolchain.vendor_dir)),
                ]),
            ),
        ]);

        let principals_json = format!(
            "{{{}}}",
            self.users
                .principals
                .iter()
                .map(|(name, principal)| {
                    format!(
                        "{}:{}",
                        json_str(name),
                        json_object(vec![
                            ("groups", json_str_list(&principal.groups)),
                            ("home", json_str(&principal.home)),
                            ("uid", json_str(&principal.uid)),
                        ])
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let users_entries_json = format!(
            "{{{}}}",
            self.users
                .users
                .iter()
                .map(|(name, user)| {
                    format!(
                        "{}:{}",
                        json_str(name),
                        json_object(vec![
                            ("groups", json_str_list(&user.groups)),
                            ("home", json_str(&user.home)),
                            ("packages", json_str_list(&user.packages)),
                            ("profile", json_opt_str(&user.profile)),
                            ("shell", json_str(&user.shell)),
                        ])
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let users_json = json_object(vec![
            ("principals", principals_json),
            ("users", users_entries_json),
        ]);

        let services = &self.services;

        let venti_beacon_json = json_object(vec![
            ("enable", services.venti.beacon_enable.to_string()),
            ("instance", json_str(&services.venti.beacon_instance)),
            ("requiredGroups", json_str_list(&services.venti.beacon_required_groups)),
            ("tags", json_str_list(&services.venti.beacon_tags)),
        ]);
        let venti_json = json_object(vec![
            ("arenas", json_str_list(&services.venti.arenas)),
            ("beacon", venti_beacon_json),
            ("beaconTags", json_str_list(&services.venti.beacon_tags)),
            ("bloomMiB", services.venti.bloom_mib.to_string()),
            ("budgetMiB", services.venti.budget_mib.to_string()),
            ("compression", json_str(&services.venti.compression)),
            ("enable", services.venti.enable.to_string()),
            ("gcInterval", json_str(&services.venti.gc_interval)),
            ("index", json_str_list(&services.venti.index)),
            ("listenAddr", json_str(&services.venti.listen_addr)),
            ("trimEnable", services.venti.trim_enable.to_string()),
        ]);

        let fossil_beacon_json = json_object(vec![
            ("enable", services.fossil.beacon_enable.to_string()),
            ("instance", json_str(&services.fossil.beacon_instance)),
            ("requiredGroups", json_str_list(&services.fossil.beacon_required_groups)),
            ("tags", json_str_list(&services.fossil.beacon_tags)),
        ]);
        let fossil_json = json_object(vec![
            ("beacon", fossil_beacon_json),
            ("budgetMiB", services.fossil.budget_mib.to_string()),
            ("ctlPath", json_str(&services.fossil.ctl_path)),
            ("enable", services.fossil.enable.to_string()),
            ("indexPartition", json_opt_str(&services.fossil.index_partition)),
            ("listenAddr", json_str(&services.fossil.listen_addr)),
            ("partition", json_opt_str(&services.fossil.partition)),
            ("rbacKey", json_opt_str(&services.fossil.rbac_key)),
            ("rbacPolicy", json_opt_str(&services.fossil.rbac_policy)),
            ("snapshotInterval", json_str(&services.fossil.snapshot_interval)),
            ("ventiTarget", json_str(&services.fossil.venti_target)),
        ]);

        let migration_json = json_object(vec![
            ("cutoverDeadlineMs", services.cpu.migration.cutover_deadline_ms.to_string()),
            ("enable", services.cpu.migration.enable.to_string()),
            ("evacuateOnDrain", services.cpu.migration.evacuate_on_drain.to_string()),
            ("listenAddr", json_str(&services.cpu.migration.listen_addr)),
            ("maxConcurrentIn", services.cpu.migration.max_concurrent_in.to_string()),
            ("maxPreCopyRounds", services.cpu.migration.max_pre_copy_rounds.to_string()),
            ("mode", json_str(services.cpu.migration.mode.as_str())),
            (
                "stopAndCopyThresholdPages",
                services.cpu.migration.stop_and_copy_threshold_pages.to_string(),
            ),
        ]);
        let cpu_json = json_object(vec![
            ("enable", services.cpu.enable.to_string()),
            ("exportRoot", json_str(&services.cpu.export_root)),
            ("migration", migration_json),
            ("migrationEnable", services.cpu.migration_enable.to_string()),
            ("requiredGroups", json_str_list(&services.cpu.required_groups)),
        ]);

        let gpu_json = json_object(vec![
            (
                "devices",
                format!(
                    "[{}]",
                    services.gpu.devices.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
                ),
            ),
            ("enable", services.gpu.enable.to_string()),
            ("headless", services.gpu.headless.to_string()),
            ("inferDaemon", services.gpu.infer_daemon.to_string()),
            ("requiredGroups", json_str_list(&services.gpu.required_groups)),
        ]);

        let desktop_json = json_value(&desktop_normalized(&services.desktop));

        let audio_mux_json = json_object(vec![
            ("bufferMs", services.audio.mux.buffer_ms.to_string()),
            ("channels", services.audio.mux.channels.to_string()),
            ("enable", services.audio.mux.enable.to_string()),
            ("sampleRate", services.audio.mux.sample_rate.to_string()),
        ]);
        let audio_json = json_object(vec![
            ("enable", services.audio.enable.to_string()),
            ("exportSink", services.audio.export_sink.to_string()),
            ("hwDelayMs", services.audio.hw_delay_ms.to_string()),
            ("instance", json_str(&services.audio.instance)),
            ("mux", audio_mux_json),
        ]);

        let r9sl_mounts_json = format!(
            "{{{}}}",
            services
                .r9sl
                .shared_mounts
                .iter()
                .map(|(key, value)| format!("{}:{}", json_str(key), json_str(value)))
                .collect::<Vec<_>>()
                .join(",")
        );
        let r9sl_json = json_object(vec![
            ("enable", services.r9sl.enable.to_string()),
            ("initramfs", json_str(&services.r9sl.initramfs)),
            ("kernel", json_str(&services.r9sl.kernel)),
            ("memoryMiB", services.r9sl.memory_mib.to_string()),
            ("seamlessWayland", services.r9sl.seamless_wayland.to_string()),
            ("sharedMounts", r9sl_mounts_json),
            ("vcpus", services.r9sl.vcpus.to_string()),
        ]);

        let dmz_json = json_object(vec![
            ("edgeEnable", services.dmz.edge_enable.to_string()),
            ("enrollEnable", services.dmz.enroll_enable.to_string()),
            ("webEnable", services.dmz.web_enable.to_string()),
        ]);

        let roads_json = json_object(vec![
            ("crlPublishIntervalSec", services.roads.crl_publish_interval_sec.to_string()),
            ("enable", services.roads.enable.to_string()),
            ("issuerUrl", json_opt_str(&services.roads.issuer_url)),
            ("listenAddr", json_str(&services.roads.listen_addr)),
            ("storePath", json_str(&services.roads.store_path)),
        ]);
        let enrollsrv_json = json_object(vec![
            ("certTtlHours", services.enrollsrv.cert_ttl_hours.to_string()),
            ("enable", services.enrollsrv.enable.to_string()),
            ("listenAddr", json_str(&services.enrollsrv.listen_addr)),
            ("ticketStorePath", json_str(&services.enrollsrv.ticket_store_path)),
        ]);
        let crlsync_json = json_object(vec![
            ("enable", services.crlsync.enable.to_string()),
            ("keyFile", json_opt_str(&services.crlsync.key_file)),
            ("pollIntervalSec", services.crlsync.poll_interval_sec.to_string()),
            ("sources", json_str_list(&services.crlsync.sources)),
            ("targetPath", json_str(&services.crlsync.target_path)),
        ]);
        let webfs_json = json_object(vec![
            ("enable", services.webfs.enable.to_string()),
            ("maxRedirects", services.webfs.max_redirects.to_string()),
            ("mountPoint", json_str(&services.webfs.mount_point)),
            ("srvName", json_opt_str(&services.webfs.srv_name)),
            ("timeoutMs", services.webfs.timeout_ms.to_string()),
            ("userAgent", json_str(&services.webfs.user_agent)),
        ]);
        let upas_json = json_object(vec![
            ("enable", services.upas.enable.to_string()),
            ("faceDict", json_str(&services.upas.face_dict)),
            (
                "imap",
                json_object(vec![
                    ("enable", services.upas.imap.enable.to_string()),
                    ("listenAddr", json_str(&services.upas.imap.listen_addr)),
                ]),
            ),
            ("maildir", json_str(&services.upas.maildir)),
            (
                "smtp",
                json_object(vec![("enable", services.upas.smtp_enable.to_string())]),
            ),
        ]);
        let chat_json = json_object(vec![
            ("enable", services.chat.enable.to_string()),
            ("srvName", json_str(&services.chat.srv_name)),
        ]);
        let cc_agent_json = json_object(vec![("enable", json_str(&services.cc_agent))]);
        let rexec_json = json_object(vec![
            ("dom", json_opt_str(&services.rexec.dom)),
            ("enable", services.rexec.enable.to_string()),
            ("epochFloor", services.rexec.epoch_floor.to_string()),
            ("listenAddr", json_str(&services.rexec.listen_addr)),
            ("nodeDigest", json_opt_str(&services.rexec.node_digest)),
            ("profile", json_opt_str(&services.rexec.profile)),
            ("publication", json_opt_str(&services.rexec.publication)),
            ("receipt", json_opt_str(&services.rexec.receipt)),
            ("rpc", json_opt_str(&services.rexec.rpc)),
            ("service", json_str(&services.rexec.service)),
            ("uid", json_opt_str(&services.rexec.uid)),
            ("user", json_opt_str(&services.rexec.user)),
            ("witness", json_opt_str(&services.rexec.witness)),
        ]);

        let services_json = json_object(vec![
            ("audio", audio_json),
            ("ccAgent", cc_agent_json),
            ("chat", chat_json),
            ("cpu", cpu_json),
            ("crlsync", crlsync_json),
            ("desktop", desktop_json),
            ("dmz", dmz_json),
            ("enrollsrv", enrollsrv_json),
            ("fossil", fossil_json),
            ("gpu", gpu_json),
            ("r9sl", r9sl_json),
            ("rexec", rexec_json),
            ("roads", roads_json),
            ("upas", upas_json),
            ("venti", venti_json),
            ("webfs", webfs_json),
        ]);

        let hardware_json = hardware_json(&self.hardware);

        json_object(vec![
            ("arch", json_str(self.arch.as_str())),
            ("authority", authority_json),
            ("autoUpgrade", self.auto_upgrade.to_string()),
            ("boot", boot_json),
            ("domain", json_str(&self.domain)),
            ("environment", environment_json),
            ("hardware", hardware_json),
            ("join", join_json),
            ("kernelParams", json_str_list(&self.kernel_params)),
            ("mesh", mesh_json),
            ("networking", networking_json),
            ("nvramPartition", json_str(&self.nvram_partition)),
            ("pkgIndex", json_opt_str(&self.pkg_index)),
            ("pkgIndexPubkey", json_opt_str(&self.pkg_index_pubkey)),
            ("programs", programs_json),
            ("requireNoLegacy", self.require_no_legacy.to_string()),
            ("rootfsScore", json_opt_str(&self.rootfs_score)),
            ("security", security_json),
            ("services", services_json),
            ("stateVersion", json_str(&self.state_version)),
            ("sysname", json_str(&self.sysname)),
            ("system", system_json),
            ("time", time_json),
            ("unlockPolicy", json_str(self.unlock_policy.as_str())),
            ("users", users_json),
        ])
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
        !(crate::pkgs::allowed_in_layer(name, "initrd")
            || profile == InitrdProfile::Install && name == "r9-rebuild")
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

fn is_canonical_uid_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 20
        && !(text.len() > 1 && text.starts_with('0'))
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && text != "0"
        && text.parse::<u64>().is_ok()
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

fn req_u64_field(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<u64, NixCfgError> {
    match map.get(key) {
        Some(AnnotatedValue { value: NixValue::Int(number), span }) if *number >= 0 => {
            Ok(*number as u64)
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "unsigned int",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
        None => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "non-null int",
            found: "unset".to_owned(),
            span: None,
        }),
    }
}

fn opt_u32_list(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<Vec<u32>>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::List(items), span }) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    NixValue::Int(number) => {
                        out.push(u32::try_from(*number).map_err(|_| {
                            NixCfgError::TypeMismatch {
                                attr_path: full_path.to_owned(),
                                expected: "unsigned int list",
                                found: format!("int({number})"),
                                span: Some(span.clone()),
                            }
                        })?);
                    }
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: full_path.to_owned(),
                            expected: "list of unsigned ints",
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
            expected: "list of unsigned ints",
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

fn json_object(mut fields: Vec<(&str, String)>) -> String {
    fields.sort_by(|left, right| left.0.cmp(right.0));
    format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(key, value)| format!("{}:{}", json_str(key), value))
            .collect::<Vec<_>>()
            .join(",")
    )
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
    fn removed_authority_group_registry_is_unknown_option() {
        let err = spec_err(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority("mesh.authority.groups = { wheel = 0; };"),
        )]);
        match err {
            NixCfgError::UnknownOption { attr_path, .. } => {
                assert_eq!(attr_path, "mesh.authority.groups");
            }
            other => panic!("expected UnknownOption, got {other:?}"),
        }
    }

    #[test]
    fn principal_uid_requires_full_width_canonical_decimal_string() {
        let node = spec(&[(
            "/cfg/r9/configuration.nix",
            &valid_authority(
                r#"users.principals.alice = { uid = "9007199254740993"; groups = [ "wheel" ]; };"#,
            ),
        )]);
        let principal = node.users.principals.get("alice").expect("principal");
        assert_eq!(principal.uid, "9007199254740993");
        assert!(node
            .to_canonical_json()
            .contains(r#""uid":"9007199254740993""#));
        for bad in [
            r#"users.principals.alice = { uid = 1000; };"#,
            r#"users.principals.alice = { uid = "0"; };"#,
            r#"users.principals.alice = { uid = "01"; };"#,
            r#"users.principals.alice = { uid = "18446744073709551616"; };"#,
        ] {
            let err = spec_err(&[("/cfg/r9/configuration.nix", &valid_authority(bad))]);
            assert!(
                matches!(
                    err,
                    NixCfgError::TypeMismatch { .. }
                        | NixCfgError::SchemaInvariant { code: "E_INVALID_UID", .. }
                ),
                "{bad}: {err}"
            );
        }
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
            &valid_authority(r#"system.arch = "mips64";"#),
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
        assert!(!first.contains(r#""groups":{"compute""#));
        assert!(first.contains(r#""policySeq":"0""#));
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
