#![forbid(unsafe_code)]

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackSummary {
    pub hash: String,
    pub object_count: u64,
    pub pack_path: PathBuf,
    pub idx_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometricPlan {
    pub factor: u64,
    pub loose_count: u64,
    pub absorb: Vec<PackSummary>,
    pub untouched_base: Vec<PackSummary>,
}

pub fn plan_geometric_repack(
    _loose_count: u64,
    _packs: &[PackSummary],
    _factor: u64,
) -> GeometricPlan {
    todo!("plan_geometric_repack")
}
