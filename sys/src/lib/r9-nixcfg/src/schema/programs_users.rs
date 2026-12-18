//! Users/principals option tree and types.
use super::{DefaultRule, LeafType, OptionNode, group, leaf};

pub(super) const USERS: OptionNode =
    group(&[("principals", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs))]);
