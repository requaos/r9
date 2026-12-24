//! Live theme watcher: explicit preview path, active generation pointer,
//! changed/unchanged/invalid handling and last-good retention.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use r9_desktop_config::{
    ColorRole, DesktopFile, DesktopSettings, LaunchMeta, Preset, Rgba, encode,
};
use r9_gpui::theme::{Theme, ThemeWatcher};

fn temp_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("r9-gpui-theme-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn cfg_bytes(preset: Preset) -> Vec<u8> {
    let mut settings = DesktopSettings::default();
    settings.theme.preset = preset;
    encode(&DesktopFile {
        launch: LaunchMeta {
            vdbar: false,
            workspaces: 1,
            autolaunch: Vec::new(),
            startup_windows: Vec::new(),
        },
        settings,
        legacy: false,
    })
    .unwrap()
}

fn write_generation(root: &Path, generation: &str, preset: Preset) {
    let dir = root.join("generations").join(generation).join("svc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("desktop.cfg"), cfg_bytes(preset)).unwrap();
}

fn dark_bg() -> Rgba {
    r9_desktop_config::Palette::preset(Preset::Dark).get(ColorRole::WindowBg)
}

fn light_bg() -> Rgba {
    r9_desktop_config::Palette::preset(Preset::Light).get(ColorRole::WindowBg)
}

#[test]
fn explicit_path_reports_changes_and_ignores_invalid_config() {
    let dir = temp_dir("explicit");
    let path = dir.join("preview.cfg");
    let path_str = path.to_string_lossy().into_owned();
    let mut watcher = ThemeWatcher::for_path(path_str);

    assert_eq!(watcher.poll(), None, "missing file keeps classic");
    assert_eq!(watcher.theme(), &Theme::classic());

    fs::write(&path, cfg_bytes(Preset::Dark)).unwrap();
    let theme = watcher.poll().expect("initial dark config");
    assert_eq!(theme.rgba(ColorRole::WindowBg), dark_bg());
    assert_eq!(watcher.theme(), &theme);
    assert_eq!(watcher.poll(), None, "unchanged config is quiet");

    fs::write(&path, cfg_bytes(Preset::Light)).unwrap();
    let theme = watcher.poll().expect("light config change");
    assert_eq!(theme.rgba(ColorRole::WindowBg), light_bg());
    assert_eq!(watcher.poll(), None);

    // Partially written / invalid config is ignored and the last good theme
    // is retained.
    fs::write(&path, b"version=1\nvdbar=true\n").unwrap();
    assert_eq!(watcher.poll(), None);
    assert_eq!(watcher.theme().rgba(ColorRole::WindowBg), light_bg());
    let diagnostic = watcher.last_diagnostic().expect("invalid config diagnostic");
    assert!(diagnostic.contains("preview.cfg"), "{diagnostic}");
    let count = watcher.diagnostics().len();
    assert_eq!(watcher.poll(), None);
    assert_eq!(watcher.diagnostics().len(), count, "unchanged invalid file is quiet");

    // Oversized config is rejected without replacing the last good theme.
    fs::write(&path, vec![b'x'; r9_desktop_config::MAX_FILE_BYTES + 1]).unwrap();
    assert_eq!(watcher.poll(), None);
    assert_eq!(watcher.theme().rgba(ColorRole::WindowBg), light_bg());

    fs::write(&path, cfg_bytes(Preset::Dark)).unwrap();
    let theme = watcher.poll().expect("valid config after invalid");
    assert_eq!(theme.rgba(ColorRole::WindowBg), dark_bg());
    assert!(watcher.diagnostics().is_empty(), "recovery clears diagnostics");
    assert_eq!(watcher.poll(), None);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn active_watcher_follows_current_generation_pointer() {
    let root = temp_dir("active");
    write_generation(&root, "gen-0001", Preset::Dark);
    fs::write(root.join("current"), "gen-0001\n").unwrap();
    let mut watcher = ThemeWatcher::active_at_root(root.to_string_lossy().into_owned());

    let theme = watcher.poll().expect("dark generation");
    assert_eq!(theme.rgba(ColorRole::WindowBg), dark_bg());
    assert_eq!(watcher.poll(), None);

    write_generation(&root, "gen-0002", Preset::Light);
    fs::write(root.join("current"), "gen-0002\n").unwrap();
    let theme = watcher.poll().expect("light generation");
    assert_eq!(theme.rgba(ColorRole::WindowBg), light_bg());
    assert_eq!(watcher.poll(), None);

    // A malformed pointer is diagnosed and keeps the last good theme.
    fs::write(root.join("current"), "not-a-generation\n").unwrap();
    assert_eq!(watcher.poll(), None);
    assert_eq!(watcher.theme().rgba(ColorRole::WindowBg), light_bg());
    let diagnostic = watcher.last_diagnostic().expect("pointer diagnostic");
    assert!(diagnostic.contains("invalid generation"), "{diagnostic}");

    // Restoring the same generation is unchanged.
    fs::write(root.join("current"), "gen-0002\n").unwrap();
    assert_eq!(watcher.poll(), None);
    assert_eq!(watcher.theme().rgba(ColorRole::WindowBg), light_bg());

    // A new generation with a broken config keeps the last good theme, then a
    // valid write is picked up.
    let dir = root.join("generations/gen-0003/svc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("desktop.cfg"), b"garbage\n").unwrap();
    fs::write(root.join("current"), "gen-0003\n").unwrap();
    assert_eq!(watcher.poll(), None);
    assert_eq!(watcher.theme().rgba(ColorRole::WindowBg), light_bg());
    fs::write(dir.join("desktop.cfg"), cfg_bytes(Preset::Dark)).unwrap();
    let theme = watcher.poll().expect("fixed generation");
    assert_eq!(theme.rgba(ColorRole::WindowBg), dark_bg());

    let _ = fs::remove_dir_all(root);
}

#[test]
fn background_watcher_delivers_initial_and_changed_themes() {
    let dir = temp_dir("background");
    let path = dir.join("preview.cfg");
    fs::write(&path, cfg_bytes(Preset::Dark)).unwrap();
    let watcher = ThemeWatcher::for_path(path.to_string_lossy().into_owned());
    let (tx, rx) = mpsc::channel();
    let mut handle = watcher.spawn_background(Duration::from_millis(20), move |theme| {
        let _ = tx.send(theme);
    });
    assert!(handle.is_running());
    let first = rx.recv_timeout(Duration::from_secs(2)).expect("initial theme");
    assert_eq!(first.rgba(ColorRole::WindowBg), dark_bg());
    fs::write(&path, cfg_bytes(Preset::Light)).unwrap();
    let second = rx.recv_timeout(Duration::from_secs(2)).expect("changed theme");
    assert_eq!(second.rgba(ColorRole::WindowBg), light_bg());
    handle.stop();
    assert!(!handle.is_running());
    let _ = fs::remove_dir_all(dir);
}
