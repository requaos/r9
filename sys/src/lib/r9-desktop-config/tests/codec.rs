use r9_desktop_config::{
    CodecError, ColorRole, DesktopFile, DesktopSettings, ErrorCode, LaunchMeta, MAX_FILE_BYTES,
    OrnamentTheme, Ornaments, PillarFade, PillarLedges, RawDesktopSettings, RawScrollStep,
    Trigger, decode, encode, validate,
};

const CLASSIC: &[u8] = include_bytes!("../fixtures/classic-default.cfg");
const EXAMPLE: &[u8] = include_bytes!("../fixtures/example-dark.cfg");
const LEGACY: &[u8] = include_bytes!("../fixtures/legacy.cfg");
const MODERN: &[u8] = include_bytes!("../fixtures/example-modern.cfg");
const MODERN_3D: &[u8] = include_bytes!("../fixtures/example-modern-3d.cfg");
const GEN_INSTALLER: &[u8] = include_bytes!("../fixtures/gen-0000-installer.cfg");
const ORNAMENTS: &[u8] = include_bytes!("../fixtures/ornaments-enabled.cfg");

fn launch() -> LaunchMeta {
    LaunchMeta {
        vdbar: true,
        workspaces: 4,
        autolaunch: vec!["acme".into()],
        startup_windows: vec![],
    }
}

fn file(settings: DesktopSettings) -> DesktopFile {
    DesktopFile { launch: launch(), settings, legacy: false }
}

fn example_raw() -> RawDesktopSettings {
    let mut r = RawDesktopSettings {
        background_image: Some("/lib/wall/shore.png".into()),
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
        mouse_bindings: [
            "ctrl+right=button2",
            "alt+left=button3",
            "shift+right=cut",
            "meta+left=paste",
            "left+right=middle",
            "ctrl+alt+middle=button1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        scroll_lines_per_step: RawScrollStep::Int(5),
        scroll_invert: true,
        scroll_follows_pointer: false,
        ..Default::default()
    };
    r.theme_colors.insert(ColorRole::FocusBorder, "#65D9BF".into());
    r.theme_colors.insert(ColorRole::Cursor, "#FFCA68".into());
    r.theme_colors.insert(ColorRole::WindowBgUnfocused, "#232830F0".into());
    r
}

fn every_key_raw() -> RawDesktopSettings {
    let mut r = RawDesktopSettings {
        background_image: Some(format!("/{}", "w".repeat(1023))),
        background_fit: "tile".into(),
        background_color: Some("#abcdef80".into()),
        theme_preset: "light".into(),
        theme_border_width: 16,
        theme_window_corner_radius: 256,
        theme_window_bevel_enable: true,
        theme_menu_corner_radius: 64,
        theme_menu_item_corner_radius: 32,
        theme_menu_item_gap: 16,
        theme_menu_item_inset: 16,
        theme_menu_item_bevel_enable: true,
        theme_menu_item_bevel_thickness: 8,
        theme_scrollbar_track_corner_radius: 32,
        theme_scrollbar_thumb_corner_radius: 32,
        shadow_enable: true,
        shadow_offset_x: -128,
        shadow_offset_y: 128,
        shadow_radius: 64,
        shadow_spread: 32,
        shadow_color: "#AbCdEf80".into(),
        shadow_opacity: 0,
        opacity_focused: 0,
        opacity_unfocused: 1,
        font_source: "plan9".into(),
        font_family: "mono".into(),
        font_path: Some(format!("/{}.font", "f".repeat(1018))),
        font_fallback_paths: vec![
            "/lib/font/fallback-a.ttf".into(),
            "/lib/font/fallback-b.otf".into(),
        ],
        true_color: false,
        font_scale: 6,
        font_size: 96,
        font_line_spacing: 32,
        font_padding: 32,
        font_weight: "bold".into(),
        font_antialias: true,
        mouse_bindings: Trigger::ALL
            .iter()
            .enumerate()
            .map(|(i, t)| format!("{t}=button{}", i % 3 + 1))
            .collect(),
        chord_window_ms: 250,
        chord_slop_px: 32,
        scroll_lines_per_step: RawScrollStep::Int(i64::MAX),
        scroll_invert: true,
        scroll_follows_pointer: false,
        scroll_wheel_enable: false,
        ornaments_enable: true,
        ornaments_dwell_delay_ms: 3_600_000,
        ornaments_growth_tick_ms: 2000,
        ornaments_default_theme: "filigree".into(),
        ornaments_pillar_ledges: "screen-bottom".into(),
        ornaments_pillar_fade: "smooth-alpha".into(),
        ornaments_vine_sway: true,
        ..Default::default()
    };
    for (i, role) in ColorRole::ALL.iter().enumerate() {
        r.theme_colors
            .insert(*role, format!("#{:02x}{:02X}{:02x}{:02X}", i, i * 3, i * 5, 255 - i));
    }
    r
}

fn roundtrip(f: &DesktopFile) -> Vec<u8> {
    let bytes = encode(f).unwrap();
    assert_eq!(encode(f).unwrap(), bytes);
    assert_eq!(&decode(&bytes).unwrap(), f);
    bytes
}

fn text(f: &DesktopFile) -> String {
    String::from_utf8(encode(f).unwrap()).unwrap()
}

#[test]
fn defaults_match_fixture() {
    assert_eq!(roundtrip(&file(DesktopSettings::default())), CLASSIC);
}

#[test]
fn design_example_matches_fixture() {
    let settings = validate(&example_raw()).unwrap();
    assert_eq!(roundtrip(&file(settings)), EXAMPLE);
}

#[test]
fn legacy_fixture_round_trips() {
    let f = decode(LEGACY).unwrap();
    assert!(f.legacy);
    assert_eq!(f.settings, DesktopSettings::default());
    assert_eq!(
        f.launch,
        LaunchMeta {
            vdbar: false,
            workspaces: 2,
            autolaunch: vec!["acme".into(), "stats".into()],
            startup_windows: vec![],
        }
    );
    assert_eq!(encode(&f).unwrap(), LEGACY);
}

#[test]
fn legacy_matches_old_generator_format() {
    let old = format!("vdbar={}\nworkspaces={}\n", true, 4u32);
    let f = decode(old.as_bytes()).unwrap();
    assert!(f.legacy);
    assert!(f.launch.autolaunch.is_empty());
    let f = decode(b"vdbar=true\nworkspaces=4\nautolaunch=100%#x\n").unwrap();
    assert_eq!(f.launch.autolaunch, ["100%#x"]);
    assert_eq!(encode(&f).unwrap(), b"vdbar=true\nworkspaces=4\nautolaunch=100%#x\n");
}

#[test]
fn every_key_non_default() {
    let settings = validate(&every_key_raw()).unwrap();
    let f = DesktopFile {
        launch: LaunchMeta {
            vdbar: false,
            workspaces: u32::MAX,
            autolaunch: vec!["acme".into(), "".into(), "a=b".into()],
            startup_windows: vec![],
        },
        settings,
        legacy: false,
    };
    let bytes = roundtrip(&f);
    let s = String::from_utf8(bytes).unwrap();
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines.len(), 1 + 2 + 3 + 47 + 30 + 112 + 2);
    assert!(s.contains("\ninput.scroll.linesPerStep=9223372036854775807\n"));
    assert!(s.contains("\neffects.dropShadow.offsetX=-128\n"));
    assert!(s.contains("\nworkspaces=4294967295\n"));
    assert!(s.contains("\ninput.scroll.wheel.enable=false\n"));
    assert!(s.contains("\nshell.trueColor=false\n"));
    assert!(s.contains("\nornaments.defaultTheme=filigree\n"));
    assert!(s.contains("\nornaments.dwellDelayMs=3600000\n"));
    assert!(s.contains("\nornaments.enable=true\n"));
    assert!(s.contains("\nornaments.growthTickMs=2000\n"));
    assert!(s.contains("\nornaments.pillarFade=smooth-alpha\n"));
    assert!(s.contains("\nornaments.pillarLedges=screen-bottom\n"));
    assert!(s.contains("\nornaments.vineSway=true\n"));
    assert!(s.contains("\ntheme.window.cornerRadius=256\n"));
    assert!(s.contains("\ntheme.window.bevel.enable=true\n"));
    assert!(s.contains("\ntheme.menu.cornerRadius=64\n"));
    assert!(s.contains("\ntheme.menu.itemCornerRadius=32\n"));
    assert!(s.contains("\ntheme.menu.itemGap=16\n"));
    assert!(s.contains("\ntheme.menu.itemInset=16\n"));
    assert!(s.contains("\ntheme.menu.itemBevel.enable=true\n"));
    assert!(s.contains("\ntheme.menu.itemBevel.thickness=8\n"));
    assert!(s.contains("\ntheme.scrollbar.trackCornerRadius=32\n"));
    assert!(s.contains("\ntheme.scrollbar.thumbCornerRadius=32\n"));
    assert!(s.contains("\nautolaunch=\n"));
    assert!(s.contains("\nautolaunch=a=b\n"));
    let keys: Vec<&str> = lines[6..6 + 77].iter().map(|l| l.split_once('=').unwrap().0).collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
    assert!(keys.contains(&"shell.trueColor"));
    for ornament_key in [
        "ornaments.defaultTheme",
        "ornaments.dwellDelayMs",
        "ornaments.enable",
        "ornaments.growthTickMs",
        "ornaments.pillarFade",
        "ornaments.pillarLedges",
        "ornaments.vineSway",
    ] {
        assert!(keys.contains(&ornament_key), "{ornament_key}");
    }
    assert!(
        lines[83..83 + 112].iter().all(|l| l.starts_with("input.mouse.bindings="))
    );
    assert_eq!(
        &lines[195..],
        [
            "shell.font.fallbackPaths=/lib/font/fallback-a.ttf",
            "shell.font.fallbackPaths=/lib/font/fallback-b.otf"
        ]
    );
}

#[test]
fn ttf_source_fallback_paths_and_true_color_roundtrip() {
    let fallbacks: Vec<String> =
        (0..8).map(|i| format!("/lib/font/fallback{i}.ttf")).collect();
    let raw = RawDesktopSettings {
        font_source: "ttf".into(),
        font_path: Some("/lib/font/JetBrainsMonoNerdFontMono-Regular.ttf".into()),
        font_fallback_paths: fallbacks.clone(),
        true_color: false,
        ..Default::default()
    };
    let f = file(validate(&raw).unwrap());
    let bytes = roundtrip(&f);
    let s = String::from_utf8(bytes.clone()).unwrap();
    assert_eq!(s.matches("shell.font.fallbackPaths=").count(), 8);
    assert!(s.contains("\nshell.trueColor=false\n"));
    let back = decode(&bytes).unwrap();
    assert_eq!(back.settings.shell.font.source, r9_desktop_config::FontSource::Ttf);
    assert_eq!(back.settings.shell.font.fallback_paths, fallbacks);
    assert!(!back.settings.shell.true_color);

    let default_ttf = RawDesktopSettings {
        font_source: "ttf".into(),
        font_path: Some("/lib/font/face.otf".into()),
        ..Default::default()
    };
    let bytes = roundtrip(&file(validate(&default_ttf).unwrap()));
    let s = String::from_utf8(bytes).unwrap();
    assert!(!s.contains("fallbackPaths"));
    assert!(!s.contains("trueColor"));
    let back = decode(s.as_bytes()).unwrap();
    assert!(back.settings.shell.true_color);
    assert!(back.settings.shell.font.fallback_paths.is_empty());
}

#[test]
fn legacy_decode_defaults_new_shell_fields() {
    let classic = decode(CLASSIC).unwrap();
    assert!(classic.settings.shell.true_color);
    assert!(classic.settings.shell.font.fallback_paths.is_empty());

    let explicit = classic_with(
        "input.scroll.linesPerStep=1\n",
        "input.scroll.linesPerStep=1\nshell.trueColor=true\n",
    );
    let decoded = decode(&explicit).unwrap();
    assert_eq!(decoded, classic);
    assert_eq!(encode(&decoded).unwrap(), CLASSIC);

    let fallback = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\nshell.font.fallbackPaths=/lib/font/sym.ttf\n",
    );
    let decoded = decode(&fallback).unwrap();
    assert_eq!(decoded.settings.shell.font.fallback_paths, ["/lib/font/sym.ttf"]);

    let bad_bool = classic_with(
        "input.scroll.linesPerStep=1\n",
        "input.scroll.linesPerStep=1\nshell.trueColor=yes\n",
    );
    assert_eq!(
        decode(&bad_bool),
        Err(CodecError::BadValue { line: 20, key: "shell.trueColor".into() })
    );
    let twice = classic_with(
        "input.scroll.linesPerStep=1\n",
        "input.scroll.linesPerStep=1\nshell.trueColor=false\nshell.trueColor=true\n",
    );
    assert_eq!(
        decode(&twice),
        Err(CodecError::DuplicateKey { line: 21, key: "shell.trueColor".into() })
    );
    let bad_fallback = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\nshell.font.fallbackPaths=/lib/font/sym.font\n",
    );
    match decode(&bad_fallback) {
        Err(CodecError::Invalid(e)) => {
            assert_eq!((e.code, e.path.as_str()), (ErrorCode::Path, "shell.font.fallbackPaths[0]"));
        }
        other => panic!("{other:?}"),
    }
}

// 2026-12-17 amendment: optional, omitted at its default, so pre-amendment files stay valid.
#[test]
fn wheel_enable_is_optional_and_omitted_when_on() {
    let on = decode(CLASSIC).unwrap();
    assert!(on.settings.scroll.wheel_enable);
    assert!(!text(&on).contains("wheel"));

    let raw = RawDesktopSettings { scroll_wheel_enable: false, ..Default::default() };
    let off = file(validate(&raw).unwrap());
    let bytes = roundtrip(&off);
    assert_eq!(
        bytes,
        classic_with(
            "input.scroll.linesPerStep=1\n",
            "input.scroll.linesPerStep=1\ninput.scroll.wheel.enable=false\n"
        )
    );
    assert!(!decode(&bytes).unwrap().settings.scroll.wheel_enable);

    let explicit = classic_with(
        "input.scroll.linesPerStep=1\n",
        "input.scroll.linesPerStep=1\ninput.scroll.wheel.enable=true\n",
    );
    let decoded = decode(&explicit).unwrap();
    assert_eq!(decoded, on);
    assert_eq!(encode(&decoded).unwrap(), CLASSIC);

    let k = |s: &str| s.to_string();
    let twice = classic_with(
        "input.scroll.linesPerStep=1\n",
        "input.scroll.linesPerStep=1\ninput.scroll.wheel.enable=false\ninput.scroll.wheel.enable=false\n",
    );
    assert_eq!(
        decode(&twice),
        Err(CodecError::DuplicateKey { line: 21, key: k("input.scroll.wheel.enable") })
    );
    let bad = classic_with(
        "input.scroll.linesPerStep=1\n",
        "input.scroll.linesPerStep=1\ninput.scroll.wheel.enable=off\n",
    );
    assert_eq!(
        decode(&bad),
        Err(CodecError::BadValue { line: 20, key: k("input.scroll.wheel.enable") })
    );
    let group = classic_with(
        "input.scroll.linesPerStep=1\n",
        "input.scroll.linesPerStep=1\ninput.scroll.wheel=false\n",
    );
    assert_eq!(
        decode(&group),
        Err(CodecError::UnknownKey { line: 20, key: k("input.scroll.wheel") })
    );
}

#[test]
fn page_and_signed_offsets() {
    let raw = RawDesktopSettings {
        scroll_lines_per_step: RawScrollStep::Str("page".into()),
        shadow_offset_x: -128,
        shadow_offset_y: 0,
        ..Default::default()
    };
    let f = file(validate(&raw).unwrap());
    roundtrip(&f);
    let t = text(&f);
    assert!(t.contains("\ninput.scroll.linesPerStep=page\n"));
    assert!(t.contains("\neffects.dropShadow.offsetX=-128\n"));
    assert!(t.contains("\neffects.dropShadow.offsetY=0\n"));
}

#[test]
fn escapes() {
    let raw = RawDesktopSettings {
        background_image: Some("/w/100%#=x.png".into()),
        ..Default::default()
    };
    let mut f = file(validate(&raw).unwrap());
    f.launch.autolaunch = vec![
        "a%b".into(),
        "t\tab".into(),
        "l\nf".into(),
        "c\rr".into(),
        "d\x7fe".into(),
        "\x01#=".into(),
    ];
    roundtrip(&f);
    let t = text(&f);
    assert!(t.contains("\nbackground.image=/w/100%25#=x.png\n"));
    for want in ["a%25b", "t%09ab", "l%0Af", "c%0Dr", "d%7Fe", "%01#="] {
        assert!(t.contains(&format!("\nautolaunch={want}\n")), "{want}");
    }
}

#[test]
fn size_boundary() {
    let mut f = file(DesktopSettings::default());
    f.launch.autolaunch.clear();
    let base = encode(&f).unwrap().len();
    let fill = MAX_FILE_BYTES - base - "autolaunch=\n".len();
    f.launch.autolaunch = vec!["x".repeat(fill)];
    let bytes = roundtrip(&f);
    assert_eq!(bytes.len(), MAX_FILE_BYTES);
    f.launch.autolaunch = vec!["x".repeat(fill + 1)];
    assert_eq!(encode(&f), Err(CodecError::TooLarge));
    let mut over = bytes.clone();
    over.insert(over.len() - 1, b'x');
    assert_eq!(over.len(), MAX_FILE_BYTES + 1);
    assert_eq!(decode(&over), Err(CodecError::TooLarge));
    f.launch.autolaunch = vec!["%".repeat(fill / 3 + 1)];
    assert_eq!(encode(&f), Err(CodecError::TooLarge));
}

fn classic_with(find: &str, replace: &str) -> Vec<u8> {
    let s = std::str::from_utf8(CLASSIC).unwrap();
    assert!(s.contains(find), "{find}");
    s.replacen(find, replace, 1).into_bytes()
}

#[test]
fn decode_rejections() {
    let k = |s: &str| s.to_string();
    let cases: Vec<(Vec<u8>, CodecError)> = vec![
        (
            classic_with("acme", "ac\u{0}me")
                .iter()
                .map(|b| if *b == 0 { 0xFF } else { *b })
                .collect(),
            CodecError::InvalidUtf8,
        ),
        (classic_with("vdbar=true\n", "vdbar=true\r\n"), CodecError::CarriageReturn),
        (classic_with("version=1", "version=2"), CodecError::UnsupportedVersion(k("2"))),
        (classic_with("version=1", "version=01"), CodecError::UnsupportedVersion(k("01"))),
        (classic_with("version=1", "version="), CodecError::UnsupportedVersion(k(""))),
        (
            classic_with("autolaunch=acme\n", "autolaunch=acme\n\n"),
            CodecError::MissingEquals { line: 5 },
        ),
        (classic_with("autolaunch=acme\n", "autolaunch\n"), CodecError::MissingEquals { line: 4 }),
        (classic_with("autolaunch=acme", "autolaunch=a%"), CodecError::BadEscape { line: 4 }),
        (classic_with("autolaunch=acme", "autolaunch=a%2"), CodecError::BadEscape { line: 4 }),
        (classic_with("autolaunch=acme", "autolaunch=a%zz"), CodecError::BadEscape { line: 4 }),
        (classic_with("autolaunch=acme", "autolaunch=a%0a"), CodecError::BadEscape { line: 4 }),
        (classic_with("autolaunch=acme", "autolaunch=a%41"), CodecError::BadEscape { line: 4 }),
        (
            classic_with("theme.preset=plan9-classic", "theme.preset=dark%"),
            CodecError::BadEscape { line: 29 },
        ),
        (
            classic_with("autolaunch=acme", "autolaunch=a\tb"),
            CodecError::BadValue { line: 4, key: k("autolaunch") },
        ),
        (
            classic_with("autolaunch=acme\n", "bogus=1\n"),
            CodecError::UnknownKey { line: 4, key: k("bogus") },
        ),
        (
            classic_with("theme.preset", "theme.colors.nope=#000000\ntheme.preset"),
            CodecError::UnknownKey { line: 29, key: k("theme.colors.nope") },
        ),
        (
            classic_with("theme.preset", "Theme.preset"),
            CodecError::UnknownKey { line: 29, key: k("Theme.preset") },
        ),
        (
            classic_with(
                "theme.preset=plan9-classic",
                "theme.preset=plan9-classic\ntheme.preset=dark",
            ),
            CodecError::DuplicateKey { line: 30, key: k("theme.preset") },
        ),
        (
            classic_with("workspaces=4", "workspaces=4\nvdbar=true"),
            CodecError::DuplicateKey { line: 4, key: k("vdbar") },
        ),
        (
            classic_with("autolaunch=acme", "version=1"),
            CodecError::DuplicateKey { line: 4, key: k("version") },
        ),
        (b"version=1\n".to_vec(), CodecError::MissingKey("vdbar")),
        (classic_with("theme.preset=plan9-classic\n", ""), CodecError::MissingKey("theme.preset")),
        (classic_with("background.fit=cover\n", ""), CodecError::MissingKey("background.fit")),
        (classic_with("workspaces=4\n", ""), CodecError::MissingKey("workspaces")),
        (
            classic_with("vdbar=true", "vdbar=yes"),
            CodecError::BadValue { line: 2, key: k("vdbar") },
        ),
        (
            classic_with("workspaces=4", "workspaces=-1"),
            CodecError::BadValue { line: 3, key: k("workspaces") },
        ),
        (
            classic_with("workspaces=4", "workspaces=04"),
            CodecError::BadValue { line: 3, key: k("workspaces") },
        ),
        (
            classic_with("workspaces=4", "workspaces=4294967296"),
            CodecError::BadValue { line: 3, key: k("workspaces") },
        ),
        (
            classic_with("offsetX=4", "offsetX=+4"),
            CodecError::BadValue { line: 8, key: k("effects.dropShadow.offsetX") },
        ),
        (
            classic_with("offsetX=4", "offsetX=-0"),
            CodecError::BadValue { line: 8, key: k("effects.dropShadow.offsetX") },
        ),
        (
            classic_with("offsetX=4", "offsetX=99999999999999999999"),
            CodecError::BadValue { line: 8, key: k("effects.dropShadow.offsetX") },
        ),
        (
            classic_with("enable=false", "enable=FALSE"),
            CodecError::BadValue { line: 7, key: k("effects.dropShadow.enable") },
        ),
    ];
    for (i, (bytes, want)) in cases.into_iter().enumerate() {
        assert_eq!(decode(&bytes), Err(want), "case {i}: {:?}", String::from_utf8_lossy(&bytes));
    }
}

#[test]
fn decoded_values_are_validated() {
    let invalid = |find: &str, replace: &str, code: ErrorCode, path: &str| match decode(
        &classic_with(find, replace),
    ) {
        Err(CodecError::Invalid(e)) => assert_eq!((e.code, e.path.as_str()), (code, path)),
        other => panic!("{other:?}"),
    };
    invalid("borderWidth=4", "borderWidth=17", ErrorCode::Border, "theme.borderWidth");
    invalid("linesPerStep=1", "linesPerStep=0", ErrorCode::Scroll, "input.scroll.linesPerStep");
    invalid("linesPerStep=1", "linesPerStep=Page", ErrorCode::Scroll, "input.scroll.linesPerStep");
    invalid("fit=cover", "fit=zoom", ErrorCode::Fit, "background.fit");
    invalid(
        "theme.preset=plan9-classic",
        "theme.preset=plan9-classic\ninput.mouse.bindings=left=button1\ninput.mouse.bindings=left=button2",
        ErrorCode::BindingConflict,
        "input.mouse.bindings[1]",
    );
    invalid(
        "background.fit=cover",
        "background.fit=cover\nbackground.image=/a/%0A",
        ErrorCode::Path,
        "background.image",
    );
}

#[test]
fn legacy_rejections() {
    assert_eq!(
        decode(b"vdbar=true\nworkspaces=4\nbackground.fit=cover\n"),
        Err(CodecError::UnknownKey { line: 3, key: "background.fit".into() })
    );
    assert_eq!(
        decode(b"vdbar=true\nworkspaces=4\nversion=1\n"),
        Err(CodecError::UnknownKey { line: 3, key: "version".into() })
    );
    assert_eq!(decode(b"vdbar=true\n"), Err(CodecError::MissingKey("workspaces")));
    assert_eq!(decode(b""), Err(CodecError::MissingKey("vdbar")));
    assert_eq!(
        decode(b"vdbar=true\nvdbar=false\nworkspaces=4\n"),
        Err(CodecError::DuplicateKey { line: 2, key: "vdbar".into() })
    );
}

#[test]
fn encode_rejections() {
    let mut bad = DesktopSettings::default();
    bad.theme.border_width = 99;
    match encode(&file(bad)) {
        Err(CodecError::Invalid(e)) => assert_eq!(e.path, "theme.borderWidth"),
        other => panic!("{other:?}"),
    }
    let customized = DesktopFile { legacy: true, ..file(validate(&example_raw()).unwrap()) };
    assert_eq!(encode(&customized), Err(CodecError::LegacyCustomized));
    let mut ctl = DesktopFile { legacy: true, ..file(DesktopSettings::default()) };
    ctl.launch.autolaunch = vec!["ok".into(), "a\nb".into()];
    assert_eq!(encode(&ctl), Err(CodecError::BadValue { line: 4, key: "autolaunch".into() }));
}

#[test]
fn missing_final_newline_is_accepted() {
    let f = decode(&CLASSIC[..CLASSIC.len() - 1]).unwrap();
    assert_eq!(encode(&f).unwrap(), CLASSIC);
}

#[test]
fn errors_display() {
    for e in [CodecError::TooLarge, CodecError::MissingKey("vdbar"), CodecError::LegacyCustomized] {
        assert!(!e.to_string().is_empty());
    }
}


#[test]
fn appearance_keys_are_optional_and_omitted_at_defaults() {
    let classic = decode(CLASSIC).unwrap();
    assert_eq_appearance_defaults(&classic.settings);
    let text = String::from_utf8(encode(&classic).unwrap()).unwrap();
    assert!(!text.contains("theme.window"));
    assert!(!text.contains("theme.menu"));
    assert!(!text.contains("theme.scrollbar"));
    assert!(!text.contains("menuItemBg"));

    let raw = RawDesktopSettings {
        theme_window_corner_radius: 10,
        theme_border_width: 4,
        theme_window_bevel_enable: true,
        theme_menu_corner_radius: 12,
        theme_menu_item_corner_radius: 11,
        theme_menu_item_gap: 4,
        theme_menu_item_inset: 5,
        theme_menu_item_bevel_enable: true,
        theme_menu_item_bevel_thickness: 2,
        theme_scrollbar_track_corner_radius: 5,
        theme_scrollbar_thumb_corner_radius: 6,
        ..Default::default()
    };
    let mut raw = raw;
    raw.theme_colors.insert(ColorRole::MenuItemBg, "#273139".into());
    let f = file(validate(&raw).unwrap());
    let bytes = roundtrip(&f);
    let s = String::from_utf8(bytes.clone()).unwrap();
    assert!(s.contains("\ntheme.window.cornerRadius=10\n"));
    assert!(s.contains("\ntheme.window.bevel.enable=true\n"));
    assert!(s.contains("\ntheme.menu.cornerRadius=12\n"));
    assert!(s.contains("\ntheme.menu.itemCornerRadius=11\n"));
    assert!(s.contains("\ntheme.menu.itemGap=4\n"));
    assert!(s.contains("\ntheme.menu.itemInset=5\n"));
    assert!(s.contains("\ntheme.menu.itemBevel.enable=true\n"));
    assert!(s.contains("\ntheme.menu.itemBevel.thickness=2\n"));
    assert!(s.contains("\ntheme.scrollbar.trackCornerRadius=5\n"));
    assert!(s.contains("\ntheme.scrollbar.thumbCornerRadius=6\n"));
    assert!(s.contains("\ntheme.colors.menuItemBg=#273139\n"));

    // Explicit defaults decode to the default settings and re-encode as omission.
    let explicit = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\ntheme.window.cornerRadius=0\ntheme.window.bevel.enable=false\ntheme.menu.cornerRadius=0\ntheme.menu.itemCornerRadius=0\ntheme.menu.itemGap=0\ntheme.menu.itemInset=0\ntheme.menu.itemBevel.enable=false\ntheme.menu.itemBevel.thickness=1\ntheme.scrollbar.trackCornerRadius=0\ntheme.scrollbar.thumbCornerRadius=0\ntheme.colors.menuItemBg=#EAFFEA\n",
    );
    let decoded = decode(&explicit).unwrap();
    assert_eq!(decoded.settings.to_raw().theme_window_corner_radius, 0);
    assert!(!decoded.settings.theme.window_bevel);
    assert_eq!(decoded.settings.theme.menu_item_bevel_thickness, 1);
    assert_eq!(decoded.settings.theme.colors.get(&ColorRole::MenuItemBg).unwrap().raw, "#EAFFEA");
    // menuItemBg is an explicit non-null override, so it stays; default scalars omit.
    let re = String::from_utf8(encode(&decoded).unwrap()).unwrap();
    assert!(re.contains("theme.colors.menuItemBg=#EAFFEA"));
    assert!(!re.contains("theme.window"));
    assert!(!re.contains("theme.menu."));
    assert!(!re.contains("theme.scrollbar"));
}

fn assert_eq_appearance_defaults(s: &DesktopSettings) {
    assert_eq!(s.theme.window_corner_radius, 0);
    assert!(!s.theme.window_bevel);
    assert_eq!(s.theme.menu_corner_radius, 0);
    assert_eq!(s.theme.menu_item_corner_radius, 0);
    assert_eq!(s.theme.menu_item_gap, 0);
    assert_eq!(s.theme.menu_item_inset, 0);
    assert!(!s.theme.menu_item_bevel);
    assert_eq!(s.theme.menu_item_bevel_thickness, 1);
    assert_eq!(s.theme.scrollbar_track_corner_radius, 0);
    assert_eq!(s.theme.scrollbar_thumb_corner_radius, 0);
}

#[test]
fn appearance_key_errors() {
    let k = |s: &str| s.to_string();
    let twice = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\ntheme.menu.itemGap=2\ntheme.menu.itemGap=2\n",
    );
    assert_eq!(
        decode(&twice),
        Err(CodecError::DuplicateKey { line: 31, key: k("theme.menu.itemGap") })
    );
    let bad = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\ntheme.window.bevel.width=true\n",
    );
    assert_eq!(
        decode(&bad),
        Err(CodecError::UnknownKey { line: 30, key: k("theme.window.bevel.width") })
    );
    let bad_value = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\ntheme.menu.cornerRadius=wide\n",
    );
    assert_eq!(
        decode(&bad_value),
        Err(CodecError::BadValue { line: 30, key: k("theme.menu.cornerRadius") })
    );
    let invalid = classic_with(
        "theme.borderWidth=4",
        "theme.borderWidth=1\ntheme.window.bevel.enable=true",
    );
    match decode(&invalid) {
        Err(CodecError::Invalid(e)) => {
            assert_eq!((e.code, e.path.as_str()), (ErrorCode::Border, "theme.borderWidth"));
        }
        other => panic!("{other:?}"),
    }
}


fn modern_flat_raw() -> RawDesktopSettings {
    let mut r = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_border_width: 2,
        theme_window_corner_radius: 10,
        theme_menu_corner_radius: 12,
        theme_menu_item_gap: 2,
        theme_menu_item_inset: 3,
        theme_scrollbar_track_corner_radius: 5,
        theme_scrollbar_thumb_corner_radius: 5,
        shadow_enable: true,
        shadow_offset_x: 0,
        shadow_offset_y: 5,
        shadow_radius: 12,
        shadow_opacity: 30,
        ..Default::default()
    };
    for (role, value) in [
        (ColorRole::FocusBorder, "#65C5BB"),
        (ColorRole::IdleBorder, "#495563"),
        (ColorRole::MenuBg, "#1B232B"),
        (ColorRole::MenuBorder, "#3D515B"),
        (ColorRole::MenuItemBg, "#273139"),
        (ColorRole::MenuHover, "#28665F"),
        (ColorRole::MenuText, "#E8EDF2"),
        (ColorRole::MenuHoverText, "#FFFFFF"),
        (ColorRole::ScrollBg, "#273139"),
        (ColorRole::ScrollThumb, "#8297AB"),
        (ColorRole::ScrollRule, "#566578"),
    ] {
        r.theme_colors.insert(role, value.into());
    }
    r
}

fn modern_3d_raw() -> RawDesktopSettings {
    let mut r = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_border_width: 4,
        theme_window_corner_radius: 12,
        theme_window_bevel_enable: true,
        theme_menu_corner_radius: 14,
        theme_menu_item_corner_radius: 11,
        theme_menu_item_gap: 4,
        theme_menu_item_inset: 5,
        theme_menu_item_bevel_enable: true,
        theme_menu_item_bevel_thickness: 2,
        theme_scrollbar_track_corner_radius: 6,
        theme_scrollbar_thumb_corner_radius: 6,
        ..Default::default()
    };
    for (role, value) in [
        (ColorRole::FocusBorder, "#65C5BB"),
        (ColorRole::IdleBorder, "#495563"),
        (ColorRole::MenuBg, "#182129"),
        (ColorRole::MenuBorder, "#65C5BB"),
        (ColorRole::MenuItemBg, "#303D47"),
        (ColorRole::MenuHover, "#34766E"),
        (ColorRole::MenuText, "#E8EDF2"),
        (ColorRole::MenuHoverText, "#FFFFFF"),
        (ColorRole::ScrollBg, "#273139"),
        (ColorRole::ScrollThumb, "#8297AB"),
        (ColorRole::ScrollRule, "#566578"),
    ] {
        r.theme_colors.insert(role, value.into());
    }
    r
}

#[test]
fn all_old_fixtures_remain_byte_identical() {
    for (name, bytes) in [
        ("classic-default", CLASSIC),
        ("example-dark", EXAMPLE),
        ("example-modern", MODERN),
        ("example-modern-3d", MODERN_3D),
        ("gen-0000-installer", GEN_INSTALLER),
        ("legacy", LEGACY),
    ] {
        let decoded = decode(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(decoded.settings.ornaments, Ornaments::default(), "{name}");
        let encoded = encode(&decoded).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            encoded,
            bytes,
            "{name}: {}",
            String::from_utf8_lossy(&encoded)
        );
    }
}

#[test]
fn ornaments_fixture_matches_encoder_and_wire_order() {
    let raw = RawDesktopSettings {
        ornaments_enable: true,
        ornaments_dwell_delay_ms: 15000,
        ornaments_growth_tick_ms: 150,
        ornaments_default_theme: "filigree".into(),
        ornaments_pillar_ledges: "screen-bottom".into(),
        ornaments_pillar_fade: "smooth-alpha".into(),
        ornaments_vine_sway: true,
        ..Default::default()
    };
    let f = file(validate(&raw).unwrap());
    let bytes = roundtrip(&f);
    assert_eq!(bytes, ORNAMENTS);
    let decoded = decode(ORNAMENTS).unwrap();
    assert_eq!(decoded, f);
    assert_eq!(decoded.settings.ornaments, f.settings.ornaments);
    assert_eq!(
        decoded.settings.ornaments,
        Ornaments {
            enable: true,
            dwell_delay_ms: 15000,
            growth_tick_ms: 150,
            default_theme: OrnamentTheme::Filigree,
            pillar_ledges: PillarLedges::ScreenBottom,
            pillar_fade: PillarFade::SmoothAlpha,
            vine_sway: true,
        }
    );
    let text = String::from_utf8(ORNAMENTS.to_vec()).unwrap();
    let expected_block = "\
input.scroll.linesPerStep=1
ornaments.defaultTheme=filigree
ornaments.dwellDelayMs=15000
ornaments.enable=true
ornaments.growthTickMs=150
ornaments.pillarFade=smooth-alpha
ornaments.pillarLedges=screen-bottom
ornaments.vineSway=true
shell.font.antialias=false
";
    assert!(text.contains(expected_block), "{text}");
    let mut last = 0;
    for key in [
        "ornaments.defaultTheme",
        "ornaments.dwellDelayMs",
        "ornaments.enable",
        "ornaments.growthTickMs",
        "ornaments.pillarFade",
        "ornaments.pillarLedges",
        "ornaments.vineSway",
    ] {
        let pos = text.find(&format!("\n{key}=")).unwrap();
        assert!(pos > last, "{key}");
        last = pos;
    }
}

#[test]
fn ornament_defaults_omit_and_dormant_settings_encode() {
    let classic = decode(CLASSIC).unwrap();
    assert_eq!(classic.settings.ornaments, Ornaments::default());
    let classic_text = String::from_utf8(encode(&classic).unwrap()).unwrap();
    assert!(!classic_text.contains("ornament"));

    let dormant_raw = RawDesktopSettings {
        ornaments_enable: false,
        ornaments_dwell_delay_ms: 15000,
        ..Default::default()
    };
    let dormant = file(validate(&dormant_raw).unwrap());
    let bytes = roundtrip(&dormant);
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(text.matches("\nornaments.").count(), 1);
    assert!(text.contains("\nornaments.dwellDelayMs=15000\n"));
    assert!(!text.contains("ornaments.enable"));
    let back = decode(text.as_bytes()).unwrap();
    assert!(!back.settings.ornaments.enable);
    assert_eq!(back.settings.ornaments.dwell_delay_ms, 15000);

    let raw = RawDesktopSettings {
        ornaments_default_theme: "moss".into(),
        ornaments_growth_tick_ms: 10,
        ornaments_pillar_ledges: "screen-bottom".into(),
        ornaments_pillar_fade: "smooth-alpha".into(),
        ornaments_vine_sway: true,
        ..Default::default()
    };
    let f = file(validate(&raw).unwrap());
    let text = String::from_utf8(roundtrip(&f)).unwrap();
    assert!(!text.contains("ornaments.enable"));
    assert!(!text.contains("ornaments.dwellDelayMs"));
    assert!(text.contains("\nornaments.defaultTheme=moss\n"));
    assert!(text.contains("\nornaments.growthTickMs=10\n"));
    assert!(text.contains("\nornaments.pillarFade=smooth-alpha\n"));
    assert!(text.contains("\nornaments.pillarLedges=screen-bottom\n"));
    assert!(text.contains("\nornaments.vineSway=true\n"));

    let boundary_raw = RawDesktopSettings {
        ornaments_enable: true,
        ornaments_dwell_delay_ms: 0,
        ornaments_growth_tick_ms: 10,
        ornaments_default_theme: "moss".into(),
        ornaments_pillar_ledges: "screen-bottom".into(),
        ornaments_pillar_fade: "smooth-alpha".into(),
        ornaments_vine_sway: true,
        ..Default::default()
    };
    let boundary = file(validate(&boundary_raw).unwrap());
    let text = String::from_utf8(roundtrip(&boundary)).unwrap();
    assert!(text.contains("\nornaments.dwellDelayMs=0\n"));
    assert!(text.contains("\nornaments.growthTickMs=10\n"));
}

#[test]
fn ornament_explicit_defaults_reencode_as_omission() {
    let classic = decode(CLASSIC).unwrap();
    let defaults = [
        ("ornaments.defaultTheme", "by-label"),
        ("ornaments.dwellDelayMs", "10000"),
        ("ornaments.enable", "false"),
        ("ornaments.growthTickMs", "125"),
        ("ornaments.pillarFade", "bayer-dither"),
        ("ornaments.pillarLedges", "windows"),
        ("ornaments.vineSway", "false"),
    ];
    for (key, value) in defaults {
        let explicit = classic_with(
            "theme.preset=plan9-classic\n",
            &format!("theme.preset=plan9-classic\n{key}={value}\n"),
        );
        let decoded = decode(&explicit).unwrap();
        assert_eq!(decoded, classic, "{key}={value}");
        assert_eq!(encode(&decoded).unwrap(), CLASSIC, "{key}={value}");
    }
    let all_lines = defaults
        .iter()
        .map(|(k, v)| format!("{k}={v}\n"))
        .collect::<String>();
    let explicit = classic_with(
        "theme.preset=plan9-classic\n",
        &format!("theme.preset=plan9-classic\n{all_lines}"),
    );
    let decoded = decode(&explicit).unwrap();
    assert_eq!(decoded, classic);
    assert_eq!(encode(&decoded).unwrap(), CLASSIC);
}

#[test]
fn ornament_key_errors() {
    let k = |s: &str| s.to_string();
    let valid = [
        ("ornaments.defaultTheme", "moss"),
        ("ornaments.dwellDelayMs", "15000"),
        ("ornaments.enable", "true"),
        ("ornaments.growthTickMs", "150"),
        ("ornaments.pillarFade", "smooth-alpha"),
        ("ornaments.pillarLedges", "screen-bottom"),
        ("ornaments.vineSway", "true"),
    ];
    for (key, value) in valid {
        let twice = classic_with(
            "theme.preset=plan9-classic\n",
            &format!("theme.preset=plan9-classic\n{key}={value}\n{key}={value}\n"),
        );
        assert_eq!(
            decode(&twice),
            Err(CodecError::DuplicateKey { line: 31, key: k(key) }),
            "{key}"
        );
    }
    let malformed = [
        ("ornaments.dwellDelayMs", "abc"),
        ("ornaments.dwellDelayMs", "-0"),
        ("ornaments.dwellDelayMs", "+1"),
        ("ornaments.dwellDelayMs", ""),
        ("ornaments.dwellDelayMs", "99999999999999999999"),
        ("ornaments.growthTickMs", "1.5"),
        ("ornaments.growthTickMs", "1e3"),
        ("ornaments.enable", "yes"),
        ("ornaments.enable", "1"),
        ("ornaments.vineSway", "TRUE"),
    ];
    for (key, value) in malformed {
        let bytes = classic_with(
            "theme.preset=plan9-classic\n",
            &format!("theme.preset=plan9-classic\n{key}={value}\n"),
        );
        assert_eq!(
            decode(&bytes),
            Err(CodecError::BadValue { line: 30, key: k(key) }),
            "{key}={value}"
        );
    }
    let bad_escape = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\nornaments.defaultTheme=%\n",
    );
    assert_eq!(decode(&bad_escape), Err(CodecError::BadEscape { line: 30 }));
    let bad_escape_lower = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\nornaments.pillarFade=smooth%2dal%70ha\n",
    );
    assert_eq!(decode(&bad_escape_lower), Err(CodecError::BadEscape { line: 30 }));
    let control = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\nornaments.pillarLedges=win\tdows\n",
    );
    assert_eq!(
        decode(&control),
        Err(CodecError::BadValue { line: 30, key: k("ornaments.pillarLedges") })
    );
    for (key, value) in [
        ("ornaments.unknown", "true"),
        ("ornaments.enableExtra", "true"),
        ("ornaments", "true"),
        ("ornament.enable", "true"),
    ] {
        let bytes = classic_with(
            "theme.preset=plan9-classic\n",
            &format!("theme.preset=plan9-classic\n{key}={value}\n"),
        );
        assert_eq!(
            decode(&bytes),
            Err(CodecError::UnknownKey { line: 30, key: k(key) }),
            "{key}"
        );
    }

    let invalid = |key: &str, value: &str, code: ErrorCode, path: &str| {
        let bytes = classic_with(
            "theme.preset=plan9-classic\n",
            &format!("theme.preset=plan9-classic\n{key}={value}\n"),
        );
        match decode(&bytes) {
            Err(CodecError::Invalid(e)) => {
                assert_eq!((e.code, e.path.as_str()), (code, path), "{key}={value}")
            }
            other => panic!("{key}={value}: {other:?}"),
        }
    };
    invalid(
        "ornaments.dwellDelayMs",
        "-1",
        ErrorCode::OrnamentTiming,
        "ornaments.dwellDelayMs",
    );
    invalid(
        "ornaments.dwellDelayMs",
        "3600001",
        ErrorCode::OrnamentTiming,
        "ornaments.dwellDelayMs",
    );
    invalid(
        "ornaments.growthTickMs",
        "9",
        ErrorCode::OrnamentTiming,
        "ornaments.growthTickMs",
    );
    invalid(
        "ornaments.growthTickMs",
        "2001",
        ErrorCode::OrnamentTiming,
        "ornaments.growthTickMs",
    );
    invalid(
        "ornaments.defaultTheme",
        "bogus",
        ErrorCode::OrnamentTheme,
        "ornaments.defaultTheme",
    );
    invalid(
        "ornaments.defaultTheme",
        "Moss",
        ErrorCode::OrnamentTheme,
        "ornaments.defaultTheme",
    );
    invalid(
        "ornaments.pillarLedges",
        "bogus",
        ErrorCode::OrnamentPillar,
        "ornaments.pillarLedges",
    );
    invalid(
        "ornaments.pillarFade",
        "bogus",
        ErrorCode::OrnamentPillar,
        "ornaments.pillarFade",
    );

    let multi = classic_with(
        "theme.preset=plan9-classic\n",
        "theme.preset=plan9-classic\nornaments.growthTickMs=9\nornaments.defaultTheme=bogus\nornaments.pillarLedges=bogus\nornaments.pillarFade=bogus\nornaments.dwellDelayMs=-1\n",
    );
    match decode(&multi) {
        Err(CodecError::Invalid(e)) => {
            assert_eq!(
                (e.code, e.path.as_str()),
                (ErrorCode::OrnamentTiming, "ornaments.dwellDelayMs")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ornament_keys_are_rejected_in_legacy_files() {
    let cases = [
        ("ornaments.defaultTheme", "by-label"),
        ("ornaments.dwellDelayMs", "10000"),
        ("ornaments.enable", "false"),
        ("ornaments.growthTickMs", "125"),
        ("ornaments.pillarFade", "bayer-dither"),
        ("ornaments.pillarLedges", "windows"),
        ("ornaments.vineSway", "false"),
    ];
    for (key, value) in cases {
        let text = format!("vdbar=true\nworkspaces=4\n{key}={value}\n");
        assert_eq!(
            decode(text.as_bytes()),
            Err(CodecError::UnknownKey { line: 3, key: key.to_string() }),
            "{key}"
        );
    }
    let enabled = file(validate(&RawDesktopSettings {
        ornaments_enable: true,
        ..Default::default()
    }).unwrap());
    let legacy_enabled = DesktopFile { legacy: true, ..enabled };
    assert_eq!(encode(&legacy_enabled), Err(CodecError::LegacyCustomized));
    let dormant = file(validate(&RawDesktopSettings {
        ornaments_dwell_delay_ms: 15000,
        ..Default::default()
    }).unwrap());
    let legacy_dormant = DesktopFile { legacy: true, ..dormant };
    assert_eq!(encode(&legacy_dormant), Err(CodecError::LegacyCustomized));
}

#[test]
fn modern_examples_match_fixtures_on_every_architecture() {
    let flat = validate(&modern_flat_raw()).unwrap();
    assert_eq!(
        String::from_utf8(roundtrip(&file(flat))).unwrap(),
        String::from_utf8(MODERN.to_vec()).unwrap()
    );
    let three_d = validate(&modern_3d_raw()).unwrap();
    assert_eq!(
        String::from_utf8(roundtrip(&file(three_d))).unwrap(),
        String::from_utf8(MODERN_3D.to_vec()).unwrap()
    );
    // The encoded bytes are pure deterministic text, independent of host layout.
    assert_eq!(decode(MODERN).unwrap().settings.theme.window_corner_radius, 10);
    assert!(decode(MODERN_3D).unwrap().settings.theme.window_bevel);
    assert_eq!(decode(MODERN_3D).unwrap().settings.theme.menu_item_bevel_thickness, 2);
}
