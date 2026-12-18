//! Mesh authority/join/discovery, CPU, DMZ and ccAgent option trees and types.
use std::collections::BTreeMap;

use super::{DefaultRule, LeafType, OptionNode, group, leaf};

const CPU_MIGRATION: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("maxConcurrentIn", leaf(LeafType::Int, DefaultRule::Int(4))),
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
    ("groups", leaf(LeafType::AttrsOfInt, DefaultRule::GroupsDefault)),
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
pub struct CpuRole {
    pub enable: bool,
    pub export_root: String,
    pub required_groups: Vec<String>,
    pub migration_enable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmzRoles {
    pub web_enable: bool,
    pub enroll_enable: bool,
    pub edge_enable: bool,
}
