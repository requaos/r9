//! Host tests: the installer's live-preview config writer preserves launch
//! metadata and never mutates its gen-0000 source.

use std::fs;
use std::path::{Path, PathBuf};

use inst::preview::{
    DEFAULT_PREVIEW_PATH, DEFAULT_SOURCE_PATH, build_preview_bytes, restore_preview_config,
    write_preview_config,
};
use r9_nixcfg::r9_desktop_config::{self, GeometryValue, Preset};

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(5)
        .expect("repo root")
        .join("sys/src/lib/r9-desktop-config/fixtures/gen-0000-installer.cfg")
}

fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-inst-preview-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn custom_settings() -> r9_desktop_config::DesktopSettings {
    let mut settings = r9_desktop_config::DesktopSettings::default();
    settings.theme.preset = Preset::Dark;
    settings.theme.border_width = 6;
    settings.effects.drop_shadow.enable = true;
    settings
}

#[test]
fn preview_bytes_replace_settings_and_preserve_all_launch_metadata() {
    let fixture = fs::read(fixture_path()).unwrap();
    let base = r9_desktop_config::decode(&fixture).unwrap();
    assert_eq!(base.launch.startup_windows.len(), 1);
    assert_eq!(base.launch.startup_windows[0].label.as_deref(), Some("installer"));

    let mut source = base.clone();
    source.launch.vdbar = true;
    source.launch.workspaces = 4;
    source.launch.autolaunch = vec!["acme".to_owned(), "chat-rs".to_owned()];
    let source_bytes = r9_desktop_config::encode(&source).unwrap();

    let settings = custom_settings();
    let bytes = build_preview_bytes(&source_bytes, &settings).unwrap();
    let decoded = r9_desktop_config::decode(&bytes).unwrap();
    assert_eq!(decoded.settings, settings);
    assert_eq!(decoded.launch, source.launch);
    assert!(!decoded.legacy);
    assert_eq!(decoded.launch.startup_windows[0].command, "rc");
    assert_eq!(decoded.launch.startup_windows[0].width, GeometryValue::Text("full".to_owned()));

    assert!(build_preview_bytes(b"not a desktop.cfg\n", &settings).is_err());
}

#[test]
fn writer_updates_a_configurable_path_and_restore_returns_the_gen0_bytes() {
    assert_eq!(DEFAULT_PREVIEW_PATH, "/tmp/r9-inst-preview.cfg");
    assert_eq!(DEFAULT_SOURCE_PATH, "/cfg/r9/generations/gen-0000/svc/desktop.cfg");

    let dir = temp_dir("writer");
    let fixture = fs::read(fixture_path()).unwrap();
    let source = dir.join("gen-0000.cfg");
    let preview = dir.join("r9-inst-preview.cfg");
    fs::write(&source, &fixture).unwrap();
    let base = r9_desktop_config::decode(&fixture).unwrap();

    // No preview yet: seed from the gen-0000 source and replace settings.
    let settings = custom_settings();
    write_preview_config(&preview, &source, &settings).unwrap();
    let first = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(first.settings, settings);
    assert_eq!(first.launch, base.launch);

    // Subsequent writes decode the existing preview, still preserving launch.
    let mut updated = settings.clone();
    updated.theme.border_width = 8;
    write_preview_config(&preview, &source, &updated).unwrap();
    let second = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(second.settings, updated);
    assert_eq!(second.launch, base.launch);

    // A corrupt preview falls back to the gen-0000 source.
    fs::write(&preview, b"corrupt\n").unwrap();
    write_preview_config(&preview, &source, &updated).unwrap();
    let recovered = r9_desktop_config::decode(&fs::read(&preview).unwrap()).unwrap();
    assert_eq!(recovered.settings, updated);
    assert_eq!(recovered.launch, base.launch);

    // Quit/Reset restore the original bytes and leave gen-0000 untouched.
    restore_preview_config(&preview, &source).unwrap();
    assert_eq!(fs::read(&preview).unwrap(), fixture);
    assert_eq!(fs::read(&source).unwrap(), fixture);

    let _ = fs::remove_dir_all(&dir);
}
