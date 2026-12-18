//! Boot, initrd, storage, Venti and Fossil option trees and types.
use super::{DefaultRule, LeafType, OptionNode, group, leaf};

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
    ("beacon", VENTI_BEACON),
]);

pub(super) const FOSSIL: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("partition", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("ventiTarget", leaf(LeafType::Str, DefaultRule::VentiTarget)),
    ("snapshotInterval", leaf(LeafType::Str, DefaultRule::Str("15m"))),
    ("listenAddr", leaf(LeafType::Str, DefaultRule::Str("tcp!*!564"))),
    ("beacon", FOSSIL_BEACON),
]);

const BOOT_INITRD: OptionNode = group(&[
    ("profile", leaf(LeafType::Enum(&["local", "net", "install"]), DefaultRule::Str("local"))),
    ("packages", leaf(LeafType::ListOfStr, DefaultRule::InitrdPackages)),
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

pub(super) const BOOT: OptionNode = group(&[
    ("initrd", BOOT_INITRD),
    ("loader", BOOT_LOADER),
    ("kernelParams", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("nvram", BOOT_NVRAM),
    ("swap", BOOT_SWAP),
    ("disks", BOOT_DISKS),
]);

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
