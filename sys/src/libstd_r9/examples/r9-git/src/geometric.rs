//! Strict geometric packfile maintenance (default factor `r = 2`).
//!
//! Given sorted packs and loose objects, the smallest split index `k` with
//! `packs[k].object_count >= factor * (loose_count + sum(packs[0..k]))`
//! divides the repository: packs `[0..k]` and loose objects are absorbed
//! into one new immutable pack, while `packs[k..]` are untouched bases that
//! are never opened for writing and never unlinked.

#![forbid(unsafe_code)]

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackSummary {
    pub hash: String,
    pub object_count: u64,
    pub pack_path: PathBuf,
    pub idx_path: PathBuf,
}

impl PackSummary {
    pub fn new(hash: impl Into<String>, object_count: u64) -> PackSummary {
        let hash = hash.into();
        PackSummary {
            hash,
            object_count,
            pack_path: PathBuf::new(),
            idx_path: PathBuf::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometricPlan {
    pub factor: u64,
    pub loose_count: u64,
    pub absorb: Vec<PackSummary>,
    pub untouched_base: Vec<PackSummary>,
}

impl GeometricPlan {
    pub fn absorb_object_count(&self) -> u64 {
        self.absorb.iter().map(|p| p.object_count).sum()
    }

    pub fn merged_object_count(&self) -> u64 {
        self.absorb_object_count() + self.loose_count
    }

    pub fn is_noop(&self) -> bool {
        self.absorb.is_empty() && self.loose_count == 0
    }
}

/// Plan strict geometric maintenance.
///
/// Packs are sorted ascending by `object_count`, tie-broken by `pack hash`.
/// The smallest split index `k` satisfying the geometric threshold leaves
/// `packs[k..]` untouched; `packs[0..k]` and all loose objects form `absorb`.
/// If no pack satisfies the threshold, every pack is absorbed (`k = len`).
pub fn plan_geometric_repack(
    loose_count: u64,
    packs: &[PackSummary],
    factor: u64,
) -> GeometricPlan {
    let factor = factor.max(2);
    let mut sorted: Vec<PackSummary> = packs.to_vec();
    sorted.sort_by(|a, b| {
        a.object_count
            .cmp(&b.object_count)
            .then_with(|| a.hash.cmp(&b.hash))
    });
    let mut prefix = 0u64;
    let mut split = sorted.len();
    for (k, pack) in sorted.iter().enumerate() {
        let threshold_base = loose_count.saturating_add(prefix);
        let threshold = factor.saturating_mul(threshold_base);
        if pack.object_count >= threshold {
            split = k;
            break;
        }
        prefix = prefix.saturating_add(pack.object_count);
    }
    let absorb = sorted[..split].to_vec();
    let untouched_base = sorted[split..].to_vec();
    GeometricPlan {
        factor,
        loose_count,
        absorb,
        untouched_base,
    }
}
