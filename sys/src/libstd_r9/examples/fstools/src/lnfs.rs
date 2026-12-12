//! lnfs and unlnfs — long names through short ones.
//!
//! `lnfs` renames every entry of a directory whose name is longer than 14
//! bytes to a generated short name and records `short=long` in
//! `.longnames`; `unlnfs` reads that file and renames the entries back.
//! The mapping is plain text so it can be inspected and repaired.

use std::collections::BTreeMap;
use std::path::Path;

const MAP: &str = ".longnames";

/// A stable short name for `long`, unique in `used`.
pub fn short_name(long: &str, used: &mut std::collections::BTreeSet<String>) -> String {
    let stem: String = long
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(8)
        .collect();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in long.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    }
    let mut candidate = format!("{stem}~{:04x}", hash & 0xffff);
    let mut n = 0u32;
    while used.contains(&candidate) {
        n += 1;
        candidate = format!("{stem}~{:04x}", (hash.wrapping_add(u64::from(n))) & 0xffff);
    }
    used.insert(candidate.clone());
    candidate
}

/// Rename long entries of `dir` to short ones, writing `.longnames`.
pub fn pack(dir: &Path) -> Result<usize, String> {
    let mut used = std::collections::BTreeSet::new();
    let mut map = BTreeMap::new();
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|error| format!("lnfs: {}: {error}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("lnfs: {error}"))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == MAP || name == "." || name == ".." || name.len() <= 14 {
            continue;
        }
        let short = short_name(&name, &mut used);
        std::fs::rename(entry.path(), dir.join(&short))
            .map_err(|error| format!("lnfs: {name}: {error}"))?;
        map.insert(short, name);
    }
    write_map(dir, &map)?;
    Ok(map.len())
}

/// Rename the entries back from `.longnames`.
pub fn unpack(dir: &Path) -> Result<usize, String> {
    let map = read_map(dir)?;
    for (short, long) in &map {
        let from = dir.join(short);
        if !from.exists() {
            continue;
        }
        std::fs::rename(&from, dir.join(long))
            .map_err(|error| format!("unlnfs: {short}: {error}"))?;
    }
    let _ = std::fs::remove_file(dir.join(MAP));
    Ok(map.len())
}

fn write_map(dir: &Path, map: &BTreeMap<String, String>) -> Result<(), String> {
    let mut text = String::new();
    for (short, long) in map {
        text.push_str(short);
        text.push('=');
        text.push_str(long);
        text.push('\n');
    }
    std::fs::write(dir.join(MAP), text).map_err(|error| format!("lnfs: {MAP}: {error}"))
}

fn read_map(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let text = std::fs::read_to_string(dir.join(MAP))
        .map_err(|error| format!("unlnfs: {MAP}: {error}"))?;
    let mut map = BTreeMap::new();
    for line in text.lines() {
        if let Some((short, long)) = line.split_once('=') {
            map.insert(short.to_string(), long.to_string());
        }
    }
    Ok(map)
}
