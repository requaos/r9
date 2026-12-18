#![forbid(unsafe_code)]

use std::path::Path;

pub fn pack_loose_objects(_repo_root: &Path, _cache_mib: u64) -> Result<Option<String>, String> {
    todo!("pack_loose_objects")
}
