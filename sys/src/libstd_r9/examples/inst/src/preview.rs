//! Best-effort live appearance preview for the graphical installer.
//!
//! The installer session starts rio on `/tmp/r9-inst-preview.cfg`, a disposable
//! copy of gen-0000's `svc/desktop.cfg`.  Desktop edits replace the preview's
//! `settings` with the authoritative `WizardCore` settings while preserving the
//! launch metadata (`startupWindow`, `vdbar`, `workspaces`, `autolaunch`) so
//! the installer's own window keeps running.  gen-0000, `/cfg/r9/current` and
//! staged Nix are never touched.

use std::fs;
use std::path::Path;

use r9_nixcfg::r9_desktop_config::{self, DesktopSettings};

/// The preview path rio is launched with in the gen-0000 installer session.
pub const DEFAULT_PREVIEW_PATH: &str = "/tmp/r9-inst-preview.cfg";
/// The immutable gen-0000 source used to seed and restore the preview.
pub const DEFAULT_SOURCE_PATH: &str = "/cfg/r9/generations/gen-0000/svc/desktop.cfg";

/// Decode `existing` (the current preview or gen-0000 fixture), preserve its
/// launch metadata, replace its settings with `settings`, and encode a valid
/// `desktop.cfg`.
pub fn build_preview_bytes(
    existing: &[u8],
    settings: &DesktopSettings,
) -> Result<Vec<u8>, String> {
    let mut file =
        r9_desktop_config::decode(existing).map_err(|error| format!("decode preview source: {error}"))?;
    file.settings = settings.clone();
    // A headerless legacy config can only encode default settings and no
    // startup windows; once customized, write the current v1 form.
    if file.legacy
        && (settings != &DesktopSettings::default() || !file.launch.startup_windows.is_empty())
    {
        file.legacy = false;
    }
    r9_desktop_config::encode(&file).map_err(|error| format!("encode preview config: {error}"))
}

/// Write a preview config at `preview_path` from `settings`, preserving the
/// launch metadata of the existing preview (falling back to `source_path`).
pub fn write_preview_config(
    preview_path: &Path,
    source_path: &Path,
    settings: &DesktopSettings,
) -> Result<(), String> {
    let bytes = match fs::read(preview_path) {
        Ok(existing) => match build_preview_bytes(&existing, settings) {
            Ok(bytes) => bytes,
            Err(_) => {
                let source = fs::read(source_path)
                    .map_err(|error| format!("read {}: {error}", source_path.display()))?;
                build_preview_bytes(&source, settings)?
            }
        },
        Err(_) => {
            let source = fs::read(source_path)
                .map_err(|error| format!("read {}: {error}", source_path.display()))?;
            build_preview_bytes(&source, settings)?
        }
    };
    ensure_preview_parent(preview_path)?;
    fs::write(preview_path, bytes)
        .map_err(|error| format!("write {}: {error}", preview_path.display()))
}

/// Restore the preview verbatim from the original gen-0000 config (Quit/Reset).
pub fn restore_preview_config(preview_path: &Path, source_path: &Path) -> Result<(), String> {
    let source = fs::read(source_path)
        .map_err(|error| format!("read {}: {error}", source_path.display()))?;
    r9_desktop_config::decode(&source)
        .map_err(|error| format!("decode {}: {error}", source_path.display()))?;
    ensure_preview_parent(preview_path)?;
    fs::write(preview_path, source)
        .map_err(|error| format!("write {}: {error}", preview_path.display()))
}

/// Ensure the preview's directory exists before writing (the gen-0000
/// session seeds `/tmp`, but a minimal root may not have it yet).
fn ensure_preview_parent(preview_path: &Path) -> Result<(), String> {
    let Some(parent) = preview_path.parent() else { return Ok(()) };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    fs::create_dir_all(parent).map_err(|error| format!("create {}: {error}", parent.display()))
}
