//! tarsplit — cut a tar volume into independent volumes under a size.
//!
//! Every output is a whole tar archive: members are never split, and each
//! output ends with the two zero blocks.

use crate::tar;

/// Split `data` into `(name, volume)` pieces, each at most `limit` bytes,
/// named `prefix` followed by a five-digit number.
pub fn split(data: &[u8], limit: usize, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    if limit < 512 + 1024 {
        return Err("tarsplit: implausible maximum size".into());
    }
    let entries = tar::entries(data)?;
    let mut out = Vec::new();
    let mut group: Vec<tar::Entry> = Vec::new();
    let mut size = 1024usize;
    for entry in entries {
        let member = 512 + entry.data.len().div_ceil(512) * 512;
        if member + 1024 > limit {
            return Err(format!(
                "tarsplit: archive member {} exceeds the size limit",
                entry.path
            ));
        }
        if size + member > limit {
            let name = format!("{prefix}{:05}", out.len());
            out.push((name, tar::pack(&group)));
            group.clear();
            size = 1024;
        }
        size += member;
        group.push(entry);
    }
    if !group.is_empty() || out.is_empty() {
        let name = format!("{prefix}{:05}", out.len());
        out.push((name, tar::pack(&group)));
    }
    Ok(out)
}
