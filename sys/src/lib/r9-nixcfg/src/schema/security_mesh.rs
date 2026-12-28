//! Mesh authority/join/discovery, CPU, DMZ and ccAgent option trees and types.
#![allow(dead_code)]

use std::collections::BTreeMap;

use crate::error::NixCfgError;
use crate::value::{AnnotatedValue, NixValue};

use super::{
    DefaultRule, LeafType, OptionNode, get_submap, group, is_canonical_uid_text, leaf, opt_bool,
    opt_str, opt_str_list, opt_u32,
};

pub const REXEC_SERVICE: &str = "rexec";
pub const REXEC_EXECUTABLE: &str = "/bin/rexexec";

const REXEC_OPTION_KEYS: &[&str] = &[
    "enable",
    "listenAddr",
    "service",
    "dom",
    "user",
    "uid",
    "profile",
    "rpc",
    "publication",
    "receipt",
    "witness",
    "nodeDigest",
    "epochFloor",
];

pub(super) const REXEC: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!17009"))),
    ("service", leaf(LeafType::Enum(&["rexec"]), DefaultRule::Str("rexec"))),
    ("dom", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("user", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("uid", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("profile", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("rpc", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("publication", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("receipt", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("witness", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("nodeDigest", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("epochFloor", leaf(LeafType::Int, DefaultRule::Int(1))),
]);

const CPU_MIGRATION: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("maxConcurrentIn", leaf(LeafType::Int, DefaultRule::Int(4))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("0.0.0.0:17039"))),
    ("mode", leaf(LeafType::Enum(&["live", "sim"]), DefaultRule::Str("live"))),
    ("maxPreCopyRounds", leaf(LeafType::Int, DefaultRule::Int(8))),
    ("stopAndCopyThresholdPages", leaf(LeafType::Int, DefaultRule::Int(256))),
    ("cutoverDeadlineMs", leaf(LeafType::Int, DefaultRule::Int(2000))),
    ("evacuateOnDrain", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

pub(super) const CPU: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("exportRoot", leaf(LeafType::Str, DefaultRule::Str("/"))),
    ("requiredGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&["compute"]))),
    ("migration", CPU_MIGRATION),
]);

const DMZ_WEB: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);
const DMZ_ENROLL: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);
const DMZ_EDGE: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);

pub(super) const DMZ: OptionNode =
    group(&[("web", DMZ_WEB), ("enroll", DMZ_ENROLL), ("edge", DMZ_EDGE)]);

pub(super) const CC_AGENT: OptionNode = group(&[(
    "enable",
    leaf(LeafType::Enum(&["auto", "always", "never"]), DefaultRule::Str("auto")),
)]);

pub(super) const AUTHORITY: OptionNode = group(&[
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
    ("attenuatedGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
]);

pub(super) const JOIN: OptionNode = group(&[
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

pub(super) const DISCOVER: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("autoMountDom", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("unhealthyAfterSec", leaf(LeafType::Int, DefaultRule::Int(30))),
    ("deadAfterSec", leaf(LeafType::Int, DefaultRule::Int(330))),
    ("softUnionMounts", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("meshScale", leaf(LeafType::NullOrStr, DefaultRule::Null)),
]);

pub(super) const FACTOTUM: OptionNode = group(&[
    ("vaultPath", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("autoReloadCrl", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("residentProfile", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("supervise", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

pub(super) const RBAC: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("policyPath", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("trustKeyPath", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("membershipPath", leaf(LeafType::NullOrStr, DefaultRule::Null)),
]);

pub(super) const SECURITY: OptionNode = group(&[("factotum", FACTOTUM), ("rbac", RBAC)]);

pub(super) const ROADS: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!17044"))),
    ("issuerUrl", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("storePath", leaf(LeafType::Str, DefaultRule::Str("/cfg/r9/roads"))),
    ("crlPublishIntervalSec", leaf(LeafType::Int, DefaultRule::Int(300))),
]);

pub(super) const ENROLLSRV: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::EnrollsrvEnable)),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!17038"))),
    ("ticketStorePath", leaf(LeafType::Str, DefaultRule::Str("/cfg/r9/enroll/tickets"))),
    ("certTtlHours", leaf(LeafType::Int, DefaultRule::Int(720))),
]);

pub(super) const CRLSYNC: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::CrlsyncEnable)),
    ("pollIntervalSec", leaf(LeafType::Int, DefaultRule::Int(60))),
    ("keyFile", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("sources", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("targetPath", leaf(LeafType::Str, DefaultRule::Str("/cfg/r9/revoked.roar"))),
]);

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoritySpec {
    pub enable: bool,
    pub mode: AuthorityMode,
    pub root_ca_pub: Option<String>,
    pub active_signing_kid: u32,
    pub cluster_psk_ref: Option<String>,
    pub crl_validity_hours: u32,
    pub fleet_nodes_dir: Option<String>,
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
pub struct CpuRole {
    pub enable: bool,
    pub export_root: String,
    pub required_groups: Vec<String>,
    pub migration_enable: bool,
    pub migration: MigrationSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmzRoles {
    pub web_enable: bool,
    pub enroll_enable: bool,
    pub edge_enable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationMode {
    Live,
    Sim,
}

impl MigrationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Sim => "sim",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "live" => Some(Self::Live),
            "sim" => Some(Self::Sim),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactotumSpec {
    pub vault_path: Option<String>,
    pub auto_reload_crl: bool,
    pub resident_profile: Option<String>,
    pub supervise: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RbacSpec {
    pub enable: bool,
    pub policy_path: Option<String>,
    pub trust_key_path: Option<String>,
    pub membership_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecuritySpec {
    pub factotum: FactotumSpec,
    pub rbac: RbacSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoadsSpec {
    pub enable: bool,
    pub listen_addr: String,
    pub issuer_url: Option<String>,
    pub store_path: String,
    pub crl_publish_interval_sec: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnrollsrvSpec {
    pub enable: bool,
    pub listen_addr: String,
    pub ticket_store_path: String,
    pub cert_ttl_hours: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrlsyncSpec {
    pub enable: bool,
    pub poll_interval_sec: u32,
    pub key_file: Option<String>,
    pub sources: Vec<String>,
    pub target_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityServicesSpec {
    pub roads: RoadsSpec,
    pub enrollsrv: EnrollsrvSpec,
    pub crlsync: CrlsyncSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RexecSpec {
    pub enable: bool,
    pub listen_addr: String,
    pub service: String,
    pub dom: Option<String>,
    pub user: Option<String>,
    pub uid: Option<String>,
    pub profile: Option<String>,
    pub rpc: Option<String>,
    pub publication: Option<String>,
    pub receipt: Option<String>,
    pub witness: Option<String>,
    pub node_digest: Option<String>,
    pub epoch_floor: u32,
}

impl Default for RexecSpec {
    fn default() -> Self {
        Self {
            enable: false,
            listen_addr: "tcp!*!17009".to_owned(),
            service: REXEC_SERVICE.to_owned(),
            dom: None,
            user: None,
            uid: None,
            profile: None,
            rpc: None,
            publication: None,
            receipt: None,
            witness: None,
            node_digest: None,
            epoch_floor: 1,
        }
    }
}

impl RexecSpec {
    /// The frozen per-call `rexexec` configuration words.
    pub fn rexexec_args(&self) -> Vec<String> {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        vec![
            format!("dom={}", text(&self.dom)),
            format!("service={REXEC_SERVICE}"),
            format!("user={}", text(&self.user)),
            format!("uid={}", text(&self.uid)),
            format!("profile={}", text(&self.profile)),
            format!("rpc={}", text(&self.rpc)),
            format!("publication={}", text(&self.publication)),
            format!("receipt={}", text(&self.receipt)),
            format!("witness={}", text(&self.witness)),
            format!("node_digest={}", text(&self.node_digest)),
            format!("epoch_floor={}", self.epoch_floor),
        ]
    }

    /// Trusted `listen1 -t` accepting on `listenAddr` and exec'ing the per-call `rexexec`.
    pub fn listen_command(&self) -> Vec<String> {
        let mut command = vec![
            "listen1".to_owned(),
            "-t".to_owned(),
            self.listen_addr.clone(),
            REXEC_EXECUTABLE.to_owned(),
        ];
        command.extend(self.rexexec_args());
        command
    }
}

fn rexec_config(message: impl Into<String>) -> NixCfgError {
    invariant("E_REXEC_CONFIG", message)
}

fn is_rexec_domain(value: &str) -> bool {
    if value.is_empty() || value.len() > 253 {
        return false;
    }
    value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && label.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
                && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn is_rexec_account(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 27
        && bytes[0].is_ascii_alphabetic()
        && bytes.iter().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
        })
        && value != "none"
        && value != "root"
}

fn is_rexec_profile(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn is_rexec_listen_addr(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("tcp!") else {
        return false;
    };
    let Some((host, port)) = rest.rsplit_once('!') else {
        return false;
    };
    let host_ok = !host.is_empty()
        && host.len() <= 255
        && host.bytes().all(|byte| byte > b' ' && byte != 0x7f && byte != b'!');
    let port_ok = !port.is_empty()
        && port.len() <= 5
        && !port.starts_with('0')
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port != "0"
        && port.parse::<u16>().is_ok();
    host_ok && port_ok
}

fn is_absolute_clean_path(value: &str) -> bool {
    value.starts_with('/')
        && !value.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
        && !value.split('/').any(|part| part == "..")
}

fn is_nonzero_hex_pin(value: &str) -> bool {
    is_hex_64(value) && !value.bytes().all(|byte| byte == b'0')
}

pub(super) fn extract_rexec(root: &NixValue) -> Result<RexecSpec, NixCfgError> {
    let top = root_attrs(root)?;
    let services = get_submap(top, "services")?;
    let rexec = get_submap(&services, "rexec")?;
    for (key, annotated) in &rexec {
        if !REXEC_OPTION_KEYS.contains(&key.as_str()) {
            return Err(NixCfgError::UnknownOption {
                attr_path: format!("services.rexec.{key}"),
                span: Some(annotated.span.clone()),
            });
        }
    }
    let spec = RexecSpec {
        enable: opt_bool(&rexec, "services.rexec.enable", "enable")?.unwrap_or(false),
        listen_addr: opt_str(&rexec, "services.rexec.listenAddr", "listenAddr")?
            .unwrap_or_else(|| "tcp!*!17009".to_owned()),
        service: opt_str(&rexec, "services.rexec.service", "service")?
            .unwrap_or_else(|| REXEC_SERVICE.to_owned()),
        dom: opt_str(&rexec, "services.rexec.dom", "dom")?,
        user: opt_str(&rexec, "services.rexec.user", "user")?,
        uid: opt_str(&rexec, "services.rexec.uid", "uid")?,
        profile: opt_str(&rexec, "services.rexec.profile", "profile")?,
        rpc: opt_str(&rexec, "services.rexec.rpc", "rpc")?,
        publication: opt_str(&rexec, "services.rexec.publication", "publication")?,
        receipt: opt_str(&rexec, "services.rexec.receipt", "receipt")?,
        witness: opt_str(&rexec, "services.rexec.witness", "witness")?,
        node_digest: opt_str(&rexec, "services.rexec.nodeDigest", "nodeDigest")?,
        epoch_floor: opt_u32(&rexec, "services.rexec.epochFloor", "epochFloor")?.unwrap_or(1),
    };
    validate_rexec(&spec)?;
    Ok(spec)
}

pub(super) fn validate_rexec(spec: &RexecSpec) -> Result<(), NixCfgError> {
    if spec.service != REXEC_SERVICE {
        return Err(rexec_config(format!(
            "services.rexec.service must be {REXEC_SERVICE:?}"
        )));
    }
    if !is_rexec_listen_addr(&spec.listen_addr) {
        return Err(rexec_config(
            "services.rexec.listenAddr must be a canonical tcp!<host>!<port> address with port 1..=65535",
        ));
    }
    if let Some(dom) = &spec.dom
        && !is_rexec_domain(dom)
    {
        return Err(rexec_config(
            "services.rexec.dom must be a canonical domain name (1..=253 chars, labels 1..=63)",
        ));
    }
    if let Some(user) = &spec.user
        && !is_rexec_account(user)
    {
        return Err(rexec_config(
            "services.rexec.user must be a mapped service account name (valid directory name, not none or root)",
        ));
    }
    if let Some(uid) = &spec.uid
        && !is_canonical_uid_text(uid)
    {
        return Err(invariant(
            "E_INVALID_UID",
            format!(
                "services.rexec.uid must be a canonical unsigned decimal string in 1..=18446744073709551615, got '{uid}'"
            ),
        ));
    }
    if let Some(profile) = &spec.profile
        && !is_rexec_profile(profile)
    {
        return Err(rexec_config(
            "services.rexec.profile must be 1..=64 characters of [A-Za-z0-9_-]",
        ));
    }
    for (field, path) in [
        ("rpc", &spec.rpc),
        ("publication", &spec.publication),
        ("receipt", &spec.receipt),
    ] {
        if let Some(path) = path
            && !is_absolute_clean_path(path)
        {
            return Err(invariant(
                "E_INLINE_SECRET_FORBIDDEN",
                format!(
                    "services.rexec.{field} must be an absolute path without '..', never an inline secret"
                ),
            ));
        }
    }
    if let Some(witness) = &spec.witness
        && !is_nonzero_hex_pin(witness)
    {
        return Err(rexec_config(
            "services.rexec.witness must be a nonzero 64-hex public witness pin",
        ));
    }
    if let Some(node_digest) = &spec.node_digest
        && !is_nonzero_hex_pin(node_digest)
    {
        return Err(rexec_config(
            "services.rexec.nodeDigest must be a nonzero 64-hex public BLAKE3 digest",
        ));
    }
    if !(1..=65535).contains(&spec.epoch_floor) {
        return Err(rexec_config("services.rexec.epochFloor must be in 1..=65535"));
    }
    if spec.enable
        && (spec.dom.is_none()
            || spec.user.is_none()
            || spec.uid.is_none()
            || spec.profile.is_none()
            || spec.rpc.is_none()
            || spec.publication.is_none()
            || spec.receipt.is_none()
            || spec.witness.is_none()
            || spec.node_digest.is_none())
    {
        return Err(rexec_config(
            "services.rexec requires complete canonical protected-profile/trust configuration when enabled",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoverSpec {
    pub enable: bool,
    pub auto_mount_dom: bool,
    pub unhealthy_after_sec: u32,
    pub dead_after_sec: u32,
    pub soft_union_mounts: bool,
    pub mesh_scale: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationSpec {
    pub enable: bool,
    pub max_concurrent_in: u32,
    pub listen_addr: String,
    pub mode: MigrationMode,
    pub max_pre_copy_rounds: u32,
    pub stop_and_copy_threshold_pages: u32,
    pub cutover_deadline_ms: u32,
    pub evacuate_on_drain: bool,
}

fn root_attrs(root: &NixValue) -> Result<&BTreeMap<String, AnnotatedValue>, NixCfgError> {
    match root {
        NixValue::Attrs(top) => Ok(top),
        other => Err(NixCfgError::TypeMismatch {
            attr_path: "<root>".to_owned(),
            expected: "attrset",
            found: other.type_name().to_owned(),
            span: None,
        }),
    }
}

fn invariant(code: &'static str, message: impl Into<String>) -> NixCfgError {
    NixCfgError::SchemaInvariant { code, message: message.into() }
}

fn inline_secret(attr_path: &str) -> NixCfgError {
    invariant(
        "E_INLINE_SECRET_FORBIDDEN",
        format!("{attr_path} must be an absolute path or nvram:// URI, never an inline secret"),
    )
}

fn is_ref_path(value: &str) -> bool {
    value.starts_with('/') || value.starts_with("nvram://")
}

fn is_hex_64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn reject_removed_option(
    map: &BTreeMap<String, AnnotatedValue>,
    prefix: &str,
    key: &str,
) -> Result<(), NixCfgError> {
    if let Some(annotated) = map.get(key) {
        return Err(NixCfgError::UnknownOption {
            attr_path: format!("{prefix}.{key}"),
            span: Some(annotated.span.clone()),
        });
    }
    Ok(())
}

pub(super) fn extract_security(root: &NixValue) -> Result<SecuritySpec, NixCfgError> {
    let top = root_attrs(root)?;
    let security = get_submap(top, "security")?;
    let factotum = get_submap(&security, "factotum")?;
    reject_removed_option(&factotum, "security.factotum", "vaultVersion")?;
    reject_removed_option(&factotum, "security.factotum", "noiseIkV2")?;
    let rbac_map = get_submap(&security, "rbac")?;
    let spec = SecuritySpec {
        factotum: FactotumSpec {
            vault_path: opt_str(&factotum, "security.factotum.vaultPath", "vaultPath")?,
            auto_reload_crl: opt_bool(
                &factotum,
                "security.factotum.autoReloadCrl",
                "autoReloadCrl",
            )?
            .unwrap_or(true),
            resident_profile: opt_str(
                &factotum,
                "security.factotum.residentProfile",
                "residentProfile",
            )?,
            supervise: opt_bool(&factotum, "security.factotum.supervise", "supervise")?
                .unwrap_or(true),
        },
        rbac: RbacSpec {
            enable: opt_bool(&rbac_map, "security.rbac.enable", "enable")?.unwrap_or(false),
            policy_path: opt_str(&rbac_map, "security.rbac.policyPath", "policyPath")?,
            trust_key_path: opt_str(&rbac_map, "security.rbac.trustKeyPath", "trustKeyPath")?,
            membership_path: opt_str(&rbac_map, "security.rbac.membershipPath", "membershipPath")?,
        },
    };
    validate_security(&spec)?;
    Ok(spec)
}

pub(super) fn validate_security(spec: &SecuritySpec) -> Result<(), NixCfgError> {
    if let Some(vault_path) = &spec.factotum.vault_path
        && !is_ref_path(vault_path)
    {
        return Err(inline_secret("security.factotum.vaultPath"));
    }
    if let Some(trust_key_path) = &spec.rbac.trust_key_path
        && !is_ref_path(trust_key_path)
        && !is_hex_64(trust_key_path)
    {
        return Err(inline_secret("security.rbac.trustKeyPath"));
    }
    if let Some(membership_path) = &spec.rbac.membership_path
        && !is_ref_path(membership_path)
    {
        return Err(inline_secret("security.rbac.membershipPath"));
    }
    if !spec.rbac.enable
        && let Some(policy_path) = &spec.rbac.policy_path
        && !is_ref_path(policy_path)
    {
        return Err(inline_secret("security.rbac.policyPath"));
    }
    if spec.rbac.enable
        && !spec.rbac.policy_path.as_deref().is_some_and(|path| path.starts_with('/'))
    {
        return Err(invariant(
            "E_RBAC_POLICY_REQUIRED",
            "security.rbac.policyPath must be an absolute path when security.rbac.enable is true",
        ));
    }
    Ok(())
}

pub(super) fn extract_identity_services(
    root: &NixValue,
) -> Result<IdentityServicesSpec, NixCfgError> {
    let top = root_attrs(root)?;
    let services = get_submap(top, "services")?;
    let roads_map = get_submap(&services, "roads")?;
    let dmz_map = get_submap(&services, "dmz")?;
    let dmz_enroll_map = get_submap(&dmz_map, "enroll")?;
    let dmz_enroll_enable =
        opt_bool(&dmz_enroll_map, "services.dmz.enroll.enable", "enable")?.unwrap_or(false);
    let enrollsrv_map = get_submap(&services, "enrollsrv")?;
    reject_removed_option(&enrollsrv_map, "services.enrollsrv", "offlineV2")?;
    let mesh = get_submap(top, "mesh")?;
    let join_map = get_submap(&mesh, "join")?;
    let join_enable = opt_bool(&join_map, "mesh.join.enable", "enable")?.unwrap_or(false);
    let crlsync_map = get_submap(&services, "crlsync")?;
    let spec = IdentityServicesSpec {
        roads: RoadsSpec {
            enable: opt_bool(&roads_map, "services.roads.enable", "enable")?.unwrap_or(false),
            listen_addr: opt_str(&roads_map, "services.roads.listenAddr", "listenAddr")?
                .unwrap_or_else(|| "tcp!*!17044".to_owned()),
            issuer_url: opt_str(&roads_map, "services.roads.issuerUrl", "issuerUrl")?,
            store_path: opt_str(&roads_map, "services.roads.storePath", "storePath")?
                .unwrap_or_else(|| "/cfg/r9/roads".to_owned()),
            crl_publish_interval_sec: opt_u32(
                &roads_map,
                "services.roads.crlPublishIntervalSec",
                "crlPublishIntervalSec",
            )?
            .unwrap_or(300),
        },
        enrollsrv: EnrollsrvSpec {
            enable: opt_bool(&enrollsrv_map, "services.enrollsrv.enable", "enable")?
                .unwrap_or(dmz_enroll_enable),
            listen_addr: opt_str(&enrollsrv_map, "services.enrollsrv.listenAddr", "listenAddr")?
                .unwrap_or_else(|| "tcp!*!17038".to_owned()),
            ticket_store_path: opt_str(
                &enrollsrv_map,
                "services.enrollsrv.ticketStorePath",
                "ticketStorePath",
            )?
            .unwrap_or_else(|| "/cfg/r9/enroll/tickets".to_owned()),
            cert_ttl_hours: opt_u32(
                &enrollsrv_map,
                "services.enrollsrv.certTtlHours",
                "certTtlHours",
            )?
            .unwrap_or(720),
        },
        crlsync: CrlsyncSpec {
            enable: opt_bool(&crlsync_map, "services.crlsync.enable", "enable")?
                .unwrap_or(join_enable),
            poll_interval_sec: opt_u32(
                &crlsync_map,
                "services.crlsync.pollIntervalSec",
                "pollIntervalSec",
            )?
            .unwrap_or(60),
            key_file: opt_str(&crlsync_map, "services.crlsync.keyFile", "keyFile")?,
            sources: opt_str_list(&crlsync_map, "services.crlsync.sources", "sources")?
                .unwrap_or_default(),
            target_path: opt_str(&crlsync_map, "services.crlsync.targetPath", "targetPath")?
                .unwrap_or_else(|| "/cfg/r9/revoked.roar".to_owned()),
        },
    };
    validate_identity_services(&spec)?;
    Ok(spec)
}

pub(super) fn validate_identity_services(spec: &IdentityServicesSpec) -> Result<(), NixCfgError> {
    if spec.roads.enable && spec.roads.issuer_url.as_deref().is_none_or(|url| url.is_empty()) {
        return Err(invariant(
            "E_ROADS_ISSUER_REQUIRED",
            "services.roads.issuerUrl is required when services.roads.enable is true",
        ));
    }
    if !is_ref_path(&spec.roads.store_path) {
        return Err(inline_secret("services.roads.storePath"));
    }
    if !is_ref_path(&spec.enrollsrv.ticket_store_path) {
        return Err(inline_secret("services.enrollsrv.ticketStorePath"));
    }
    if !is_ref_path(&spec.crlsync.target_path) {
        return Err(inline_secret("services.crlsync.targetPath"));
    }
    Ok(())
}

pub(super) fn extract_discover(root: &NixValue) -> Result<DiscoverSpec, NixCfgError> {
    let top = root_attrs(root)?;
    let mesh = get_submap(top, "mesh")?;
    let discover = get_submap(&mesh, "discover")?;
    let spec = DiscoverSpec {
        enable: opt_bool(&discover, "mesh.discover.enable", "enable")?.unwrap_or(true),
        auto_mount_dom: opt_bool(&discover, "mesh.discover.autoMountDom", "autoMountDom")?
            .unwrap_or(true),
        unhealthy_after_sec: opt_u32(
            &discover,
            "mesh.discover.unhealthyAfterSec",
            "unhealthyAfterSec",
        )?
        .unwrap_or(30),
        dead_after_sec: opt_u32(&discover, "mesh.discover.deadAfterSec", "deadAfterSec")?
            .unwrap_or(330),
        soft_union_mounts: opt_bool(&discover, "mesh.discover.softUnionMounts", "softUnionMounts")?
            .unwrap_or(true),
        mesh_scale: opt_str(&discover, "mesh.discover.meshScale", "meshScale")?,
    };
    validate_discover(&spec)?;
    Ok(spec)
}

pub(super) fn validate_discover(spec: &DiscoverSpec) -> Result<(), NixCfgError> {
    if spec.dead_after_sec <= spec.unhealthy_after_sec {
        return Err(invariant(
            "E_DISCOVER_TIMEOUT_ORDER",
            "mesh.discover.deadAfterSec must be greater than mesh.discover.unhealthyAfterSec",
        ));
    }
    Ok(())
}

pub(super) fn extract_migration(root: &NixValue) -> Result<MigrationSpec, NixCfgError> {
    let top = root_attrs(root)?;
    let services = get_submap(top, "services")?;
    let cpu = get_submap(&services, "cpu")?;
    let migration = get_submap(&cpu, "migration")?;
    reject_removed_option(&migration, "services.cpu.migration", "allowV3Principal")?;
    let mode_text = opt_str(&migration, "services.cpu.migration.mode", "mode")?
        .unwrap_or_else(|| "live".to_owned());
    let mode = MigrationMode::parse(&mode_text).ok_or_else(|| NixCfgError::TypeMismatch {
        attr_path: "services.cpu.migration.mode".to_owned(),
        expected: "enum string (live, sim)",
        found: format!("string({mode_text})"),
        span: None,
    })?;
    let spec = MigrationSpec {
        enable: opt_bool(&migration, "services.cpu.migration.enable", "enable")?.unwrap_or(true),
        max_concurrent_in: opt_u32(
            &migration,
            "services.cpu.migration.maxConcurrentIn",
            "maxConcurrentIn",
        )?
        .unwrap_or(4),
        listen_addr: opt_str(&migration, "services.cpu.migration.listenAddr", "listenAddr")?
            .unwrap_or_else(|| "0.0.0.0:17039".to_owned()),
        mode,
        max_pre_copy_rounds: opt_u32(
            &migration,
            "services.cpu.migration.maxPreCopyRounds",
            "maxPreCopyRounds",
        )?
        .unwrap_or(8),
        stop_and_copy_threshold_pages: opt_u32(
            &migration,
            "services.cpu.migration.stopAndCopyThresholdPages",
            "stopAndCopyThresholdPages",
        )?
        .unwrap_or(256),
        cutover_deadline_ms: opt_u32(
            &migration,
            "services.cpu.migration.cutoverDeadlineMs",
            "cutoverDeadlineMs",
        )?
        .unwrap_or(2000),
        evacuate_on_drain: opt_bool(
            &migration,
            "services.cpu.migration.evacuateOnDrain",
            "evacuateOnDrain",
        )?
        .unwrap_or(true),
    };
    validate_migration(&spec)?;
    Ok(spec)
}

pub(super) fn validate_migration(spec: &MigrationSpec) -> Result<(), NixCfgError> {
    if !(1..=32).contains(&spec.max_pre_copy_rounds) {
        return Err(invariant(
            "E_MIG_ROUNDS_RANGE",
            "services.cpu.migration.maxPreCopyRounds must be in 1..=32",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::NixCfgError;
    use crate::imports::{MemoryLoader, StdFsLoader};
    use crate::merge::ModuleFixpoint;
    use crate::schema::OptionKind;
    use crate::value::NixValue;
    use std::path::{Path, PathBuf};

    fn child<'a>(node: &'a OptionNode, name: &str) -> &'a OptionNode {
        node.children
            .iter()
            .find_map(|(key, value)| (*key == name).then_some(value))
            .unwrap_or_else(|| panic!("missing option {name}"))
    }

    fn assert_leaf(node: &OptionNode, kind: LeafType, default: DefaultRule) {
        assert_eq!(node.kind, OptionKind::Leaf(kind));
        assert_eq!(node.default, default);
    }

    fn assert_child_names(node: &OptionNode, expected: &[&str]) {
        let actual: Vec<&str> = node.children.iter().map(|(name, _)| *name).collect();
        assert_eq!(actual, expected);
    }

    fn eval_config(contents: &str) -> NixValue {
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/configuration.nix", contents);
        let mut fixpoint =
            ModuleFixpoint::load_closure(&loader, "/cfg/r9/configuration.nix", "x86_64")
                .expect("load closure");
        fixpoint.evaluate_all().expect("evaluate config")
    }

    fn fixture_path(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(4)
            .expect("repo root")
            .join("gates/nixcfg/fixtures")
            .join(name)
    }

    fn eval_fixture(name: &str) -> NixValue {
        let path = fixture_path(name);
        let mut fixpoint =
            ModuleFixpoint::load_closure(&StdFsLoader, path.to_str().expect("utf8 path"), "x86_64")
                .unwrap_or_else(|error| panic!("{name}: load closure: {error}"));
        fixpoint.evaluate_all().unwrap_or_else(|error| panic!("{name}: evaluate: {error}"))
    }

    fn expect_code<T: std::fmt::Debug>(result: Result<T, NixCfgError>, expected: &'static str) {
        match result {
            Ok(_) => panic!("expected [{expected}], got Ok"),
            Err(error) => {
                assert_eq!(error.schema_code(), Some(expected), "unexpected error: {error}");
            }
        }
    }

    fn field_config(binding: &str) -> NixValue {
        eval_config(&format!(
            r#"
            {{ ... }}:
            {{
              networking.sysname = "node";
              mesh.authority.enable = true;
              system.stateVersion = "2026.12";
              {binding}
            }}
            "#
        ))
    }

    #[test]
    fn option_tree_covers_security_identity_discovery_and_migration() {
        assert_child_names(&SECURITY, &["factotum", "rbac"]);
        let factotum = child(&SECURITY, "factotum");
        assert_child_names(
            factotum,
            &["vaultPath", "autoReloadCrl", "residentProfile", "supervise"],
        );
        assert_leaf(child(factotum, "vaultPath"), LeafType::NullOrStr, DefaultRule::Null);
        assert_leaf(child(factotum, "autoReloadCrl"), LeafType::Bool, DefaultRule::Bool(true));
        assert_leaf(child(factotum, "residentProfile"), LeafType::NullOrStr, DefaultRule::Null);
        assert_leaf(child(factotum, "supervise"), LeafType::Bool, DefaultRule::Bool(true));

        let rbac = child(&SECURITY, "rbac");
        assert_child_names(rbac, &["enable", "policyPath", "trustKeyPath", "membershipPath"]);
        assert_leaf(child(rbac, "enable"), LeafType::Bool, DefaultRule::Bool(false));
        assert_leaf(child(rbac, "policyPath"), LeafType::NullOrStr, DefaultRule::Null);
        assert_leaf(child(rbac, "trustKeyPath"), LeafType::NullOrStr, DefaultRule::Null);
        assert_leaf(child(rbac, "membershipPath"), LeafType::NullOrStr, DefaultRule::Null);

        assert_child_names(
            &ROADS,
            &["enable", "listenAddr", "issuerUrl", "storePath", "crlPublishIntervalSec"],
        );
        assert_leaf(child(&ROADS, "enable"), LeafType::Bool, DefaultRule::Bool(false));
        assert_leaf(child(&ROADS, "listenAddr"), LeafType::Str, DefaultRule::Str("tcp!*!17044"));
        assert_leaf(child(&ROADS, "issuerUrl"), LeafType::NullOrStr, DefaultRule::Null);
        assert_leaf(child(&ROADS, "storePath"), LeafType::Str, DefaultRule::Str("/cfg/r9/roads"));
        assert_leaf(child(&ROADS, "crlPublishIntervalSec"), LeafType::Int, DefaultRule::Int(300));

        assert_child_names(
            &ENROLLSRV,
            &["enable", "listenAddr", "ticketStorePath", "certTtlHours"],
        );
        assert_eq!(child(&ENROLLSRV, "enable").kind, OptionKind::Leaf(LeafType::Bool));
        assert_leaf(
            child(&ENROLLSRV, "listenAddr"),
            LeafType::Str,
            DefaultRule::Str("tcp!*!17038"),
        );
        assert_leaf(
            child(&ENROLLSRV, "ticketStorePath"),
            LeafType::Str,
            DefaultRule::Str("/cfg/r9/enroll/tickets"),
        );
        assert_leaf(child(&ENROLLSRV, "certTtlHours"), LeafType::Int, DefaultRule::Int(720));

        assert_child_names(
            &CRLSYNC,
            &["enable", "pollIntervalSec", "keyFile", "sources", "targetPath"],
        );
        assert_eq!(child(&CRLSYNC, "enable").kind, OptionKind::Leaf(LeafType::Bool));
        assert_leaf(child(&CRLSYNC, "pollIntervalSec"), LeafType::Int, DefaultRule::Int(60));
        assert_leaf(child(&CRLSYNC, "keyFile"), LeafType::NullOrStr, DefaultRule::Null);
        assert_leaf(child(&CRLSYNC, "sources"), LeafType::ListOfStr, DefaultRule::List(&[]));
        assert_leaf(
            child(&CRLSYNC, "targetPath"),
            LeafType::Str,
            DefaultRule::Str("/cfg/r9/revoked.roar"),
        );

        assert_child_names(
            &DISCOVER,
            &[
                "enable",
                "autoMountDom",
                "unhealthyAfterSec",
                "deadAfterSec",
                "softUnionMounts",
                "meshScale",
            ],
        );
        assert_leaf(child(&DISCOVER, "enable"), LeafType::Bool, DefaultRule::Bool(true));
        assert_leaf(child(&DISCOVER, "autoMountDom"), LeafType::Bool, DefaultRule::Bool(true));
        assert_leaf(child(&DISCOVER, "unhealthyAfterSec"), LeafType::Int, DefaultRule::Int(30));
        assert_leaf(child(&DISCOVER, "deadAfterSec"), LeafType::Int, DefaultRule::Int(330));
        assert_leaf(child(&DISCOVER, "softUnionMounts"), LeafType::Bool, DefaultRule::Bool(true));
        assert_leaf(child(&DISCOVER, "meshScale"), LeafType::NullOrStr, DefaultRule::Null);

        assert_child_names(
            &CPU_MIGRATION,
            &[
                "enable",
                "maxConcurrentIn",
                "listenAddr",
                "mode",
                "maxPreCopyRounds",
                "stopAndCopyThresholdPages",
                "cutoverDeadlineMs",
                "evacuateOnDrain",
            ],
        );
        assert_leaf(child(&CPU_MIGRATION, "enable"), LeafType::Bool, DefaultRule::Bool(true));
        assert_leaf(child(&CPU_MIGRATION, "maxConcurrentIn"), LeafType::Int, DefaultRule::Int(4));
        assert_leaf(
            child(&CPU_MIGRATION, "listenAddr"),
            LeafType::Str,
            DefaultRule::Str("0.0.0.0:17039"),
        );
        assert_leaf(
            child(&CPU_MIGRATION, "mode"),
            LeafType::Enum(&["live", "sim"]),
            DefaultRule::Str("live"),
        );
        assert_leaf(child(&CPU_MIGRATION, "maxPreCopyRounds"), LeafType::Int, DefaultRule::Int(8));
        assert_leaf(
            child(&CPU_MIGRATION, "stopAndCopyThresholdPages"),
            LeafType::Int,
            DefaultRule::Int(256),
        );
        assert_leaf(
            child(&CPU_MIGRATION, "cutoverDeadlineMs"),
            LeafType::Int,
            DefaultRule::Int(2000),
        );
        assert_leaf(
            child(&CPU_MIGRATION, "evacuateOnDrain"),
            LeafType::Bool,
            DefaultRule::Bool(true),
        );

        assert_child_names(
            &REXEC,
            &[
                "enable",
                "listenAddr",
                "service",
                "dom",
                "user",
                "uid",
                "profile",
                "rpc",
                "publication",
                "receipt",
                "witness",
                "nodeDigest",
                "epochFloor",
            ],
        );
        assert_leaf(child(&REXEC, "enable"), LeafType::Bool, DefaultRule::Bool(false));
        assert_leaf(
            child(&REXEC, "listenAddr"),
            LeafType::Str,
            DefaultRule::Str("tcp!*!17009"),
        );
        assert_leaf(
            child(&REXEC, "service"),
            LeafType::Enum(&["rexec"]),
            DefaultRule::Str("rexec"),
        );
        for field in ["dom", "user", "uid", "profile", "rpc", "publication", "receipt", "witness", "nodeDigest"] {
            assert_leaf(child(&REXEC, field), LeafType::NullOrStr, DefaultRule::Null);
        }
        assert_leaf(child(&REXEC, "epochFloor"), LeafType::Int, DefaultRule::Int(1));
    }

    #[test]
    fn rexec_defaults_disabled_and_validates_full_width_config() {
        let root = eval_config(
            r#"
            { ... }:
            {
              networking = { sysname = "node"; domain = "acme.r9"; };
              mesh.authority.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );
        let rexec = extract_rexec(&root).expect("rexec defaults");
        assert_eq!(rexec, RexecSpec::default());
        assert_eq!(
            rexec.rexexec_args(),
            vec![
                "dom=".to_owned(),
                "service=rexec".to_owned(),
                "user=".to_owned(),
                "uid=".to_owned(),
                "profile=".to_owned(),
                "rpc=".to_owned(),
                "publication=".to_owned(),
                "receipt=".to_owned(),
                "witness=".to_owned(),
                "node_digest=".to_owned(),
                "epoch_floor=1".to_owned(),
            ]
        );
        assert_eq!(
            rexec.listen_command(),
            vec![
                "listen1".to_owned(),
                "-t".to_owned(),
                "tcp!*!17009".to_owned(),
                "/bin/rexexec".to_owned(),
                "dom=".to_owned(),
                "service=rexec".to_owned(),
                "user=".to_owned(),
                "uid=".to_owned(),
                "profile=".to_owned(),
                "rpc=".to_owned(),
                "publication=".to_owned(),
                "receipt=".to_owned(),
                "witness=".to_owned(),
                "node_digest=".to_owned(),
                "epoch_floor=1".to_owned(),
            ]
        );

        let full = field_config(
            r#"
            services.rexec = {
              enable = true;
              dom = "acme.r9";
              user = "rexecsvc";
              uid = "18446744073709551615";
              profile = "rexec";
              rpc = "/mnt/factotum/rpc";
              publication = "/n/dom/acme.r9/publication";
              receipt = "/n/dom/acme.r9/publication/current.ack";
              witness = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
              nodeDigest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
              epochFloor = 7;
            };
            "#,
        );
        let spec = extract_rexec(&full).expect("full rexec");
        assert!(spec.enable);
        assert_eq!(spec.uid.as_deref(), Some("18446744073709551615"));
        assert_eq!(spec.rexexec_args()[3], "uid=18446744073709551615");
        assert_eq!(spec.rexexec_args()[1], "service=rexec");
    }

    #[test]
    fn valid_security_identity_mesh_fixture_extracts_documented_values() {
        let root = eval_fixture("valid-sec-roads-mig.nix");

        let security = extract_security(&root).expect("security");
        assert_eq!(security.factotum.vault_path.as_deref(), Some("/cfg/r9/factotum.vault"));
        assert!(security.factotum.auto_reload_crl);
        assert_eq!(security.factotum.resident_profile.as_deref(), Some("mesh-authority"));
        assert!(security.factotum.supervise);
        assert!(security.rbac.enable);
        assert_eq!(security.rbac.policy_path.as_deref(), Some("/cfg/r9/rbac.policy"));
        assert_eq!(security.rbac.trust_key_path.as_deref(), Some("/cfg/r9/rbac.trust.pub"));
        assert_eq!(security.rbac.membership_path.as_deref(), Some("/cfg/r9/rbac.members"));

        let identity = extract_identity_services(&root).expect("identity");
        assert!(identity.roads.enable);
        assert_eq!(identity.roads.listen_addr, "tcp!*!17044");
        assert_eq!(identity.roads.issuer_url.as_deref(), Some("https://auth.acme.r9"));
        assert_eq!(identity.roads.store_path, "/cfg/r9/roads");
        assert_eq!(identity.roads.crl_publish_interval_sec, 300);
        assert!(identity.enrollsrv.enable);
        assert_eq!(identity.enrollsrv.listen_addr, "tcp!*!17038");
        assert_eq!(identity.enrollsrv.ticket_store_path, "/cfg/r9/enroll/tickets");
        assert_eq!(identity.enrollsrv.cert_ttl_hours, 720);
        assert!(identity.crlsync.enable);
        assert_eq!(identity.crlsync.poll_interval_sec, 60);
        assert_eq!(identity.crlsync.key_file.as_deref(), Some("/adm/mesh/login.keys"));
        assert_eq!(identity.crlsync.sources, vec!["/n/dom/acme.r9/revoked.roar".to_owned()]);
        assert_eq!(identity.crlsync.target_path, "/cfg/r9/revoked.roar");

        let discover = extract_discover(&root).expect("discover");
        assert!(discover.enable);
        assert!(discover.auto_mount_dom);
        assert_eq!(discover.unhealthy_after_sec, 20);
        assert_eq!(discover.dead_after_sec, 300);
        assert!(discover.soft_union_mounts);
        assert_eq!(discover.mesh_scale.as_deref(), Some("2"));

        let migration = extract_migration(&root).expect("migration");
        assert!(migration.enable);
        assert_eq!(migration.max_concurrent_in, 4);
        assert_eq!(migration.listen_addr, "0.0.0.0:17039");
        assert_eq!(migration.mode, MigrationMode::Live);
        assert_eq!(migration.max_pre_copy_rounds, 4);
        assert_eq!(migration.stop_and_copy_threshold_pages, 128);
        assert_eq!(migration.cutover_deadline_ms, 1500);
        assert!(migration.evacuate_on_drain);
    }

    #[test]
    fn security_identity_discover_and_migration_use_documented_defaults() {
        let root = eval_config(
            r#"
            { ... }:
            {
              networking = { sysname = "node"; domain = "acme.r9"; };
              mesh.authority.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );

        let security = extract_security(&root).expect("security defaults");
        assert_eq!(security.factotum.vault_path, None);
        assert!(security.factotum.auto_reload_crl);
        assert_eq!(security.factotum.resident_profile, None);
        assert!(security.factotum.supervise);
        assert!(!security.rbac.enable);
        assert_eq!(security.rbac.policy_path, None);
        assert_eq!(security.rbac.trust_key_path, None);
        assert_eq!(security.rbac.membership_path, None);

        let identity = extract_identity_services(&root).expect("identity defaults");
        assert!(!identity.roads.enable);
        assert_eq!(identity.roads.listen_addr, "tcp!*!17044");
        assert_eq!(identity.roads.issuer_url, None);
        assert_eq!(identity.roads.store_path, "/cfg/r9/roads");
        assert_eq!(identity.roads.crl_publish_interval_sec, 300);
        assert!(!identity.enrollsrv.enable);
        assert_eq!(identity.enrollsrv.listen_addr, "tcp!*!17038");
        assert_eq!(identity.enrollsrv.ticket_store_path, "/cfg/r9/enroll/tickets");
        assert_eq!(identity.enrollsrv.cert_ttl_hours, 720);
        assert!(!identity.crlsync.enable);
        assert_eq!(identity.crlsync.poll_interval_sec, 60);
        assert_eq!(identity.crlsync.key_file, None);
        assert!(identity.crlsync.sources.is_empty());
        assert_eq!(identity.crlsync.target_path, "/cfg/r9/revoked.roar");

        let discover = extract_discover(&root).expect("discover defaults");
        assert!(discover.enable);
        assert!(discover.auto_mount_dom);
        assert_eq!(discover.unhealthy_after_sec, 30);
        assert_eq!(discover.dead_after_sec, 330);
        assert!(discover.soft_union_mounts);
        assert_eq!(discover.mesh_scale, None);

        let migration = extract_migration(&root).expect("migration defaults");
        assert!(migration.enable);
        assert_eq!(migration.max_concurrent_in, 4);
        assert_eq!(migration.listen_addr, "0.0.0.0:17039");
        assert_eq!(migration.mode, MigrationMode::Live);
        assert_eq!(migration.max_pre_copy_rounds, 8);
        assert_eq!(migration.stop_and_copy_threshold_pages, 256);
        assert_eq!(migration.cutover_deadline_ms, 2000);
        assert!(migration.evacuate_on_drain);

        let dynamic_enroll = eval_config(
            r#"
            { ... }:
            {
              networking.sysname = "enroll";
              services.dmz.enroll.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );
        let identity = extract_identity_services(&dynamic_enroll).expect("enroll dynamic default");
        assert!(identity.enrollsrv.enable);
        assert!(!identity.crlsync.enable);

        let dynamic_crl = eval_config(
            r#"
            { ... }:
            {
              networking.sysname = "crl";
              mesh.join.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );
        let identity = extract_identity_services(&dynamic_crl).expect("crl dynamic default");
        assert!(!identity.enrollsrv.enable);
        assert!(identity.crlsync.enable);
    }

    #[test]
    fn removed_version_selectors_are_unknown_options() {
        for (binding, attr_path) in [
            (r#"security.factotum.vaultVersion = "v2";"#, "security.factotum.vaultVersion"),
            (r#"security.factotum.noiseIkV2.enable = true;"#, "security.factotum.noiseIkV2"),
            (r#"services.enrollsrv.offlineV2.enable = true;"#, "services.enrollsrv.offlineV2"),
            (
                r#"services.cpu.migration.allowV3Principal = true;"#,
                "services.cpu.migration.allowV3Principal",
            ),
        ] {
            let root = field_config(binding);
            let error = if binding.starts_with("security.") {
                extract_security(&root).expect_err(binding)
            } else if binding.starts_with("services.enrollsrv.") {
                extract_identity_services(&root).expect_err(binding)
            } else {
                extract_migration(&root).expect_err(binding)
            };
            match error {
                NixCfgError::UnknownOption { attr_path: actual, .. } => {
                    assert_eq!(actual, attr_path, "{binding}");
                }
                other => panic!("{binding}: expected UnknownOption, got {other:?}"),
            }
        }
    }

    #[test]
    fn negative_security_identity_discover_and_migration_fixtures_report_codes() {
        expect_code(
            extract_security(&eval_fixture("invalid-sec-rbac-missing-policy.nix")),
            "E_RBAC_POLICY_REQUIRED",
        );
        expect_code(
            extract_identity_services(&eval_fixture("invalid-roads-missing-issuer.nix")),
            "E_ROADS_ISSUER_REQUIRED",
        );
        expect_code(
            extract_discover(&eval_fixture("invalid-discover-timeout-order.nix")),
            "E_DISCOVER_TIMEOUT_ORDER",
        );
        expect_code(
            extract_migration(&eval_fixture("invalid-mig-rounds.nix")),
            "E_MIG_ROUNDS_RANGE",
        );

        let relative_policy = field_config(
            r#"
            security.rbac.enable = true;
            security.rbac.policyPath = "relative.policy";
            "#,
        );
        expect_code(extract_security(&relative_policy), "E_RBAC_POLICY_REQUIRED");

        let equal_timeouts = field_config(
            r#"
            mesh.discover.unhealthyAfterSec = 30;
            mesh.discover.deadAfterSec = 30;
            "#,
        );
        expect_code(extract_discover(&equal_timeouts), "E_DISCOVER_TIMEOUT_ORDER");

        let zero_rounds = field_config("services.cpu.migration.maxPreCopyRounds = 0;");
        expect_code(extract_migration(&zero_rounds), "E_MIG_ROUNDS_RANGE");

        let upper_rounds = field_config("services.cpu.migration.maxPreCopyRounds = 32;");
        extract_migration(&upper_rounds).expect("upper bound is accepted");
    }

    #[test]
    fn inline_secret_invariant_covers_new_key_vault_and_token_paths() {
        let inline = "\"deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567\"";
        let inline_key = "\"deadbeef\"";
        for binding in [
            format!("security.factotum.vaultPath = {inline};"),
            format!("security.rbac.trustKeyPath = {inline_key};"),
            format!("security.rbac.membershipPath = {inline};"),
            format!("security.rbac.policyPath = {inline};"),
            format!("services.roads.storePath = {inline};"),
            format!("services.enrollsrv.ticketStorePath = {inline};"),
            format!("services.crlsync.targetPath = {inline};"),
        ] {
            let root = field_config(&binding);
            let error = if binding.starts_with("security.") {
                extract_security(&root).expect_err(&binding)
            } else {
                extract_identity_services(&root).expect_err(&binding)
            };
            expect_code(Err::<(), _>(error), "E_INLINE_SECRET_FORBIDDEN");
        }

        let valid = field_config(
            r#"
            security.factotum.vaultPath = "nvram://acme.r9/factotum.vault";
            security.rbac.trustKeyPath = "deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567";
            security.rbac.membershipPath = "/cfg/r9/rbac.members";
            services.roads.storePath = "/cfg/r9/roads";
            services.enrollsrv.ticketStorePath = "/cfg/r9/enroll/tickets";
            services.crlsync.targetPath = "nvram://acme.r9/revoked.roar";
            "#,
        );
        extract_security(&valid).expect("public key and nvram references are accepted");
        extract_identity_services(&valid).expect("absolute and nvram paths are accepted");
    }
}
