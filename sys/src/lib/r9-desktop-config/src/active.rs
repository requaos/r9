//! Load the active desktop theme from the same `R9_RIO_CONFIG` /
//! `/cfg/r9/current` generation files `rio` follows.  Missing or malformed
//! configuration falls back to the default (`plan9-classic`) resolution.

use crate::codec::{MAX_FILE_BYTES, decode};
use crate::resolve::{ResolvedDesktop, resolve};

pub const DEFAULT_ROOT: &str = "/cfg/r9";
pub const CONFIG_ENV: &str = "R9_RIO_CONFIG";

pub fn load_active_resolved() -> ResolvedDesktop {
    if let Ok(path) = std::env::var(CONFIG_ENV)
        && !path.is_empty()
    {
        return load_path(&path).unwrap_or_default();
    }
    load_resolved_at_root(DEFAULT_ROOT)
}

pub fn load_resolved_at_root(root: &str) -> ResolvedDesktop {
    let Ok(pointer) = std::fs::read_to_string(format!("{root}/current")) else {
        return ResolvedDesktop::default();
    };
    let id = pointer.trim();
    let Some(digits) = id.strip_prefix("gen-") else {
        return ResolvedDesktop::default();
    };
    if !(4..=10).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return ResolvedDesktop::default();
    }
    let path = format!("{root}/generations/{id}/svc/desktop.cfg");
    load_path(&path).unwrap_or_default()
}

fn load_path(path: &str) -> Option<ResolvedDesktop> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > MAX_FILE_BYTES {
        return None;
    }
    let file = decode(&bytes).ok()?;
    Some(resolve(&file.settings))
}
