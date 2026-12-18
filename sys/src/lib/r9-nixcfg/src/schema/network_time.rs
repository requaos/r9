//! Networking and environment option trees and types.
use super::{DefaultRule, LeafType, OptionNode, group, leaf};

pub(super) const ENVIRONMENT: OptionNode = group(&[
    ("systemPackages", leaf(LeafType::ListOfStr, DefaultRule::SystemPackages)),
    ("sourceTrees", leaf(LeafType::ListOfStr, DefaultRule::SourceTrees)),
]);

pub(super) const NETWORKING: OptionNode = group(&[
    ("sysname", leaf(LeafType::Str, DefaultRule::None)),
    ("domain", leaf(LeafType::Str, DefaultRule::None)),
    ("interfaces", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("requireNoLegacy", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentSpec {
    pub system_packages: Vec<String>,
    pub source_trees: Vec<String>,
}
