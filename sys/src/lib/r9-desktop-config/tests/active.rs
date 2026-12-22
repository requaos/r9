use std::fs;
use std::path::PathBuf;

use r9_desktop_config::{
    DesktopFile, DesktopSettings, FontSpec, LaunchMeta, Preset, load_resolved_at_root,
};

fn temp_root(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-desktop-config-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    path
}

fn write_generation(root: &PathBuf, generation: &str, settings: DesktopSettings) {
    let file = DesktopFile {
        launch: LaunchMeta {
            vdbar: false,
            workspaces: 1,
            autolaunch: Vec::new(),
            startup_windows: Vec::new(),
        },
        settings,
        legacy: false,
    };
    let bytes = r9_desktop_config::encode(&file).unwrap();
    let dir = root.join("generations").join(generation).join("svc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("desktop.cfg"), bytes).unwrap();
}

#[test]
fn active_theme_follows_current_generation_and_falls_back_to_classic() {
    let root = temp_root("active");
    let missing = load_resolved_at_root(root.to_str().unwrap());
    assert_eq!(missing.palette, r9_desktop_config::Palette::preset(Preset::Plan9Classic));

    let mut dark = DesktopSettings::default();
    dark.theme.preset = Preset::Dark;
    write_generation(&root, "gen-0001", dark);
    fs::write(root.join("current"), "gen-0001\n").unwrap();
    let resolved = load_resolved_at_root(root.to_str().unwrap());
    assert_eq!(resolved.palette.get(r9_desktop_config::ColorRole::WindowBg), r9_desktop_config::Rgba::rgb(0x22, 0x26, 0x2D));
    assert!(matches!(resolved.font, FontSpec::Builtin { .. }));

    fs::write(root.join("current"), "gen-9999\n").unwrap();
    let fallback = load_resolved_at_root(root.to_str().unwrap());
    assert_eq!(fallback.palette, r9_desktop_config::Palette::preset(Preset::Plan9Classic));
    let _ = fs::remove_dir_all(root);
}
