//! `/mnt/mig` control writes and status reads.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

pub fn format_migrate(pid: u32, target: &str) -> String {
    format!("migrate pid={pid} target={target}\n")
}

pub fn format_drain(target: &str) -> String {
    format!("drain target={target}\n")
}

/// Whether `target` names a direct `ip:port` peer for `migd --migrate`.
pub fn is_live_endpoint(target: &str) -> bool {
    target.contains(':')
        && !target.starts_with(':')
        && !target.ends_with(':')
        && !target.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
}

/// The `migd` arguments for a direct live migration.
pub fn live_migrate_args(pid: u32, target: &str) -> Vec<String> {
    vec![
        "--migrate".to_string(),
        pid.to_string(),
        "--to".to_string(),
        target.to_string(),
    ]
}

fn append(root: &Path, line: &str) -> Result<(), String> {
    let path = root.join("ctl");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(line.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

fn validate_target(target: &str) -> Result<(), String> {
    if target.is_empty()
        || target.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(format!("invalid migration target {target:?}"));
    }
    Ok(())
}

pub fn request_migrate(root: &Path, pid: u32, target: &str) -> Result<String, String> {
    validate_target(target)?;
    let line = format_migrate(pid, target);
    append(root, &line)?;
    Ok(line)
}

pub fn request_drain(root: &Path, target: &str, pids: &[u32]) -> Result<String, String> {
    validate_target(target)?;
    let mut out = format_drain(target);
    append(root, &out)?;
    for pid in pids {
        let line = format_migrate(*pid, target);
        append(root, &line)?;
        out.push_str(&line);
    }
    Ok(out)
}

pub fn control_status(root: &Path) -> Result<String, String> {
    let path = root.join("status");
    fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Filter session status lines for one `<sid>` (exact `sid=` field match).
pub fn filter_session(status: &str, sid: &str) -> String {
    let mut out = String::new();
    for line in status.lines() {
        let matches = line.split_whitespace().any(|field| field.strip_prefix("sid=") == Some(sid));
        if matches {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}
