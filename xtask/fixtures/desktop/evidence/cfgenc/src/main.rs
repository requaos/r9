//! Encodes the evidence venue's desktop.cfg cases with the real v1 codec.
//! usage: cargo run --manifest-path .../cfgenc/Cargo.toml [-- --check]

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use r9_desktop_config::{
    ColorRole, DesktopFile, LaunchMeta, RawDesktopSettings, RawScrollStep, decode, encode, validate,
};

fn encoded(raw: RawDesktopSettings) -> Vec<u8> {
    let settings = validate(&raw).unwrap_or_else(|e| panic!("validate: {e:?}"));
    let launch = LaunchMeta { vdbar: true, workspaces: 4, autolaunch: vec!["acme".into()] };
    let bytes = encode(&DesktopFile { launch, settings, legacy: false }).expect("encode");
    let back = decode(&bytes).expect("decode of encoded bytes");
    assert_eq!(encode(&back).expect("re-encode"), bytes, "codec round trip");
    bytes
}

// The design §2 example (config/example.nix) with the venue's own wallpaper.
fn example() -> RawDesktopSettings {
    let mut r = RawDesktopSettings {
        background_image: Some("/lib/wall/test-shore.png".into()),
        background_fit: "fill".into(),
        background_color: Some("#18252D".into()),
        theme_preset: "dark".into(),
        theme_border_width: 3,
        shadow_enable: true,
        shadow_offset_x: -3,
        shadow_offset_y: 6,
        shadow_radius: 10,
        shadow_spread: 1,
        shadow_color: "#051020CC".into(),
        shadow_opacity: 40,
        opacity_focused: 100,
        opacity_unfocused: 85,
        font_scale: 2,
        font_line_spacing: 3,
        font_padding: 8,
        mouse_bindings: ["ctrl+right=button2", "alt+left=button3", "shift+right=cut",
            "meta+left=paste", "left+right=middle", "ctrl+alt+middle=button1"]
            .map(String::from)
            .to_vec(),
        scroll_lines_per_step: RawScrollStep::Int(5),
        scroll_invert: true,
        scroll_follows_pointer: false,
        ..RawDesktopSettings::default()
    };
    r.theme_colors.insert(ColorRole::FocusBorder, "#65D9BF".into());
    r.theme_colors.insert(ColorRole::Cursor, "#FFCA68".into());
    r.theme_colors.insert(ColorRole::WindowBgUnfocused, "#232830F0".into());
    r
}

// config/plan9font.nix: the r9test Plan 9 face over a tiled TGA.
fn plan9font(path: &str) -> RawDesktopSettings {
    RawDesktopSettings {
        background_image: Some("/lib/wall/test-check.tga".into()),
        background_fit: "tile".into(),
        background_color: Some("#334455".into()),
        theme_preset: "light".into(),
        font_source: "plan9".into(),
        font_path: Some(path.into()),
        font_size: 18,
        font_antialias: true,
        ..RawDesktopSettings::default()
    }
}

fn cases() -> Vec<(&'static str, Vec<u8>)> {
    let classic = encoded(RawDesktopSettings::default());
    let example = encoded(example());
    let missing_wall = encoded(RawDesktopSettings {
        // Absent at switch; `r9ev putasset` writes it before the menu Reload.
        background_image: Some("/cfg/r9/assets/late-wall.png".into()),
        background_fit: "contain".into(),
        background_color: Some("#553344".into()),
        theme_preset: "dark".into(),
        ..RawDesktopSettings::default()
    });
    let plan9 = encoded(plan9font("/lib/font/r9test/r9test.font"));
    let mut no_image = plan9font("/lib/font/r9test/missing.font");
    no_image.background_image = None;
    let missing_font = encoded(no_image);
    // A light-preset file with one unknown key: decode must refuse it, so a
    // follower keeps its last good snapshot rather than turning light.
    let mut corrupt = encoded(RawDesktopSettings { theme_preset: "light".into(), ..Default::default() });
    corrupt.extend_from_slice(b"bogus.unknown=1\n");
    assert!(decode(&corrupt).is_err(), "corrupt case must not decode");
    vec![
        ("classic.cfg", classic),
        ("example.cfg", example),
        ("missing-wall.cfg", missing_wall),
        ("plan9font.cfg", plan9),
        ("missing-font.cfg", missing_font),
        ("corrupt.cfg", corrupt),
    ]
}

fn main() {
    let check = std::env::args().skip(1).any(|a| a == "--check");
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out: PathBuf = here.join("../cfg");
    let fixtures = here.join("../../../../../sys/src/lib/r9-desktop-config/fixtures");
    let all = cases();
    let classic = fs::read(fixtures.join("classic-default.cfg")).expect("classic fixture");
    assert_eq!(all[0].1, classic, "classic.cfg differs from the codec's classic-default fixture");
    let dark = String::from_utf8(fs::read(fixtures.join("example-dark.cfg")).expect("example fixture"))
        .expect("utf-8")
        .replace("/lib/wall/shore.png", "/lib/wall/test-shore.png");
    assert_eq!(all[1].1, dark.as_bytes(), "example.cfg differs from the codec's example-dark fixture");
    let mut stale = 0;
    for (name, bytes) in &all {
        let path = out.join(name);
        if check {
            if fs::read(&path).ok().as_deref() != Some(bytes.as_slice()) {
                eprintln!("cfgenc: {} is stale", path.display());
                stale += 1;
            }
        } else {
            fs::create_dir_all(&out).expect("cfg dir");
            fs::write(&path, bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        }
    }
    if stale > 0 {
        std::process::exit(1);
    }
}
