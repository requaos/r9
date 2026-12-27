use r9_desktop_config::{
    ColorRole, ColorValue, DesktopSettings, ErrorCode, ErrorCode as C, Fit, FontSource, FontWeight,
    OrnamentTheme, Ornaments, PillarFade, PillarLedges, Preset, RawDesktopSettings, RawScrollStep,
    Rgba, ScrollStep, validate, validate_guest_path,
};

type Breaker = (fn(&mut RawDesktopSettings), ErrorCode, &'static str, &'static str);

fn role_breakers() -> Vec<(ColorRole, String)> {
    ColorRole::ALL.iter().map(|r| (*r, format!("theme.colors.{}", r.key()))).collect()
}

fn head() -> Vec<Breaker> {
    vec![
        (|r| r.background_image = Some("rel/a.png".into()), C::Path, "background.image", ""),
        (|r| r.background_fit = "zoom".into(), C::Fit, "background.fit", ""),
        (|r| r.background_color = Some("red".into()), C::Color, "background.color", ""),
        (|r| r.theme_preset = "solarized".into(), C::Preset, "theme.preset", ""),
    ]
}

fn tail() -> Vec<Breaker> {
    vec![
        (|r| r.theme_border_width = 17, C::Border, "theme.borderWidth", ""),
        (|r| r.theme_window_corner_radius = 257, C::Radius, "theme.window.cornerRadius", ""),
        (|r| r.theme_menu_corner_radius = 65, C::Radius, "theme.menu.cornerRadius", ""),
        (|r| r.theme_menu_item_corner_radius = 33, C::Radius, "theme.menu.itemCornerRadius", ""),
        (|r| r.theme_menu_item_gap = 17, C::MenuLayout, "theme.menu.itemGap", ""),
        (|r| r.theme_menu_item_inset = 17, C::MenuLayout, "theme.menu.itemInset", ""),
        (|r| r.theme_menu_item_bevel_thickness = 9, C::Bevel, "theme.menu.itemBevel.thickness", ""),
        (
            |r| r.theme_scrollbar_track_corner_radius = 33,
            C::Radius,
            "theme.scrollbar.trackCornerRadius",
            "",
        ),
        (
            |r| r.theme_scrollbar_thumb_corner_radius = 33,
            C::Radius,
            "theme.scrollbar.thumbCornerRadius",
            "",
        ),
        (
            |r| {
                r.theme_window_bevel_enable = true;
                r.theme_border_width = 1;
            },
            C::Border,
            "theme.borderWidth",
            "",
        ),
        (|r| r.shadow_offset_x = 129, C::Shadow, "effects.dropShadow.offsetX", ""),
        (|r| r.shadow_offset_y = -129, C::Shadow, "effects.dropShadow.offsetY", ""),
        (|r| r.shadow_radius = 65, C::Shadow, "effects.dropShadow.radius", ""),
        (|r| r.shadow_spread = 33, C::Shadow, "effects.dropShadow.spread", ""),
        (|r| r.shadow_color = "#0000".into(), C::Color, "effects.dropShadow.color", ""),
        (|r| r.shadow_opacity = 101, C::Opacity, "effects.dropShadow.opacity", ""),
        (|r| r.opacity_focused = -1, C::Opacity, "effects.windowOpacity.focused", ""),
        (|r| r.opacity_unfocused = 101, C::Opacity, "effects.windowOpacity.unfocused", ""),
        (|r| r.font_source = "woff".into(), C::FontSource, "shell.font.source", "font"),
        (|r| r.font_family = "sans".into(), C::FontSource, "shell.font.family", "font"),
        (|r| r.font_path = Some("/a/../b.font".into()), C::Path, "shell.font.path", "font"),
        (
            |r| r.font_path = Some("/lib/font/x.font".into()),
            C::FontSource,
            "shell.font.path",
            "font",
        ),
        (
            |r| {
                r.font_source = "plan9".into();
                r.font_path = None;
            },
            C::FontSource,
            "shell.font.path",
            "font",
        ),
        (
            |r| {
                r.font_source = "plan9".into();
                r.font_path = Some("/lib/font/x.otf".into());
            },
            C::Path,
            "shell.font.path",
            "font",
        ),
        (
            |r| {
                r.font_source = "ttf".into();
                r.font_path = None;
            },
            C::FontSource,
            "shell.font.path",
            "font",
        ),
        (
            |r| {
                r.font_source = "ttf".into();
                r.font_path = Some("/lib/font/x.font".into());
            },
            C::Path,
            "shell.font.path",
            "font",
        ),
        (
            |r| r.font_fallback_paths = vec!["rel.ttf".into()],
            C::Path,
            "shell.font.fallbackPaths[0]",
            "font",
        ),
        (
            |r| r.font_fallback_paths = vec!["/lib/font/x.font".into()],
            C::Path,
            "shell.font.fallbackPaths[0]",
            "font",
        ),
        (
            |r| {
                r.font_fallback_paths =
                    (0..9).map(|i| format!("/lib/font/f{i}.ttf")).collect();
            },
            C::Path,
            "shell.font.fallbackPaths",
            "font",
        ),
        (|r| r.font_scale = 0, C::FontMetrics, "shell.font.scale", ""),
        (|r| r.font_size = 5, C::FontMetrics, "shell.font.size", ""),
        (|r| r.font_line_spacing = 33, C::FontMetrics, "shell.font.lineSpacing", ""),
        (|r| r.font_padding = -1, C::FontMetrics, "shell.font.padding", ""),
        (|r| r.font_weight = "light".into(), C::FontWeight, "shell.font.weight", ""),
        (
            |r| r.mouse_bindings = vec!["bogus".into()],
            C::Binding,
            "input.mouse.bindings[0]",
            "bind",
        ),
        (
            |r| r.mouse_bindings = vec!["left=button1".into(), "left=button2".into()],
            C::BindingConflict,
            "input.mouse.bindings[1]",
            "bind",
        ),
        (|r| r.chord_window_ms = 251, C::ChordTiming, "input.mouse.chordWindowMs", ""),
        (|r| r.chord_slop_px = 33, C::ChordTiming, "input.mouse.chordSlopPx", ""),
        (
            |r| r.scroll_lines_per_step = RawScrollStep::Int(0),
            C::Scroll,
            "input.scroll.linesPerStep",
            "",
        ),
        (|r| r.ornaments_dwell_delay_ms = -1, C::OrnamentTiming, "ornaments.dwellDelayMs", ""),
        (
            |r| r.ornaments_dwell_delay_ms = 3_600_001,
            C::OrnamentTiming,
            "ornaments.dwellDelayMs",
            "",
        ),
        (
            |r| r.ornaments_growth_tick_ms = 9,
            C::OrnamentTiming,
            "ornaments.growthTickMs",
            "",
        ),
        (
            |r| r.ornaments_growth_tick_ms = 2001,
            C::OrnamentTiming,
            "ornaments.growthTickMs",
            "",
        ),
        (
            |r| r.ornaments_default_theme = "bogus".into(),
            C::OrnamentTheme,
            "ornaments.defaultTheme",
            "",
        ),
        (
            |r| r.ornaments_pillar_ledges = "bogus".into(),
            C::OrnamentPillar,
            "ornaments.pillarLedges",
            "",
        ),
        (
            |r| r.ornaments_pillar_fade = "bogus".into(),
            C::OrnamentPillar,
            "ornaments.pillarFade",
            "",
        ),
    ]
}

// Ordered list of independent single-field breakers; colour roles sit between head and tail.
enum Step {
    Plain(Breaker),
    Role(ColorRole, String),
}

fn steps() -> Vec<Step> {
    let mut out: Vec<Step> = head().into_iter().map(Step::Plain).collect();
    out.extend(role_breakers().into_iter().map(|(r, p)| Step::Role(r, p)));
    out.extend(tail().into_iter().map(Step::Plain));
    out
}

fn apply(step: &Step, raw: &mut RawDesktopSettings) {
    match step {
        Step::Plain((f, ..)) => f(raw),
        Step::Role(role, _) => {
            raw.theme_colors.insert(*role, "#12345".into());
        }
    }
}

fn expect(step: &Step) -> (ErrorCode, String, &'static str) {
    match step {
        Step::Plain((_, c, p, g)) => (*c, p.to_string(), g),
        Step::Role(_, p) => (C::Color, p.clone(), ""),
    }
}

#[test]
fn defaults_are_valid_and_match_design() {
    let s = DesktopSettings::default();
    assert_eq!(s.background.image, None);
    assert_eq!(s.background.fit, Fit::Cover);
    assert_eq!(s.theme.preset, Preset::Plan9Classic);
    assert_eq!(s.theme.border_width, 4);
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
    assert!(!s.effects.drop_shadow.enable);
    assert_eq!((s.effects.drop_shadow.offset_x, s.effects.drop_shadow.offset_y), (4, 6));
    assert_eq!((s.effects.drop_shadow.radius, s.effects.drop_shadow.spread), (8, 0));
    assert_eq!(s.effects.drop_shadow.color.rgba, Rgba::rgb(0, 0, 0));
    assert_eq!(s.effects.drop_shadow.opacity, 35);
    assert_eq!((s.effects.opacity_focused, s.effects.opacity_unfocused), (100, 100));
    assert_eq!(s.shell.font.source, FontSource::Builtin);
    assert_eq!(s.shell.font.family, "mono");
    assert!(s.shell.font.fallback_paths.is_empty());
    assert!(s.shell.true_color);
    assert_eq!((s.shell.font.scale, s.shell.font.size), (2, 0));
    assert_eq!((s.shell.font.line_spacing, s.shell.font.padding), (2, 6));
    assert_eq!(s.shell.font.weight, FontWeight::Normal);
    assert!(s.mouse.bindings.is_empty());
    assert_eq!((s.mouse.chord_window_ms, s.mouse.chord_slop_px), (55, 4));
    assert_eq!(s.scroll.lines_per_step, ScrollStep::Lines(1));
    assert!(!s.scroll.invert && s.scroll.follows_pointer && s.scroll.wheel_enable);
    assert_eq!(s.ornaments, Ornaments::default());
    assert!(!s.ornaments.enable);
    assert_eq!(s.ornaments.dwell_delay_ms, 10000);
    assert_eq!(s.ornaments.growth_tick_ms, 125);
    assert_eq!(s.ornaments.default_theme, OrnamentTheme::ByLabel);
    assert_eq!(s.ornaments.pillar_ledges, PillarLedges::Windows);
    assert_eq!(s.ornaments.pillar_fade, PillarFade::BayerDither);
    assert!(!s.ornaments.vine_sway);
    assert_eq!(s.to_raw(), RawDesktopSettings::default());
}

#[test]
fn every_error_code_with_its_path() {
    let mut codes = std::collections::BTreeSet::new();
    for step in steps() {
        let mut raw = RawDesktopSettings::default();
        apply(&step, &mut raw);
        let (code, path, _) = expect(&step);
        let err = validate(&raw).unwrap_err();
        assert_eq!((err.code, err.path.as_str()), (code, path.as_str()), "{err}");
        assert_eq!(err.code(), code.as_str());
        assert!(
            err.to_string().starts_with(&format!("[{}] services.desktop.{path}: ", code.as_str()))
        );
        codes.insert(code.as_str());
    }
    assert_eq!(codes.len(), 20);
}

#[test]
fn first_failure_order_is_pairwise_stable() {
    let steps = steps();
    for i in 0..steps.len() {
        for j in i + 1..steps.len() {
            let (gi, gj) = (expect(&steps[i]).2, expect(&steps[j]).2);
            if !gi.is_empty() && gi == gj {
                continue;
            }
            let mut raw = RawDesktopSettings::default();
            apply(&steps[j], &mut raw);
            apply(&steps[i], &mut raw);
            let err = validate(&raw).unwrap_err();
            let (code, path, _) = expect(&steps[i]);
            assert_eq!((err.code, err.path), (code, path), "pair {i},{j}");
        }
    }
}

#[test]
fn font_group_order() {
    let mut raw = RawDesktopSettings {
        font_source: "woff".into(),
        font_family: "sans".into(),
        font_path: Some("bad".into()),
        ..Default::default()
    };
    assert_eq!(validate(&raw).unwrap_err().path, "shell.font.source");
    raw.font_source = "plan9".into();
    assert_eq!(validate(&raw).unwrap_err().path, "shell.font.family");
    raw.font_family = "mono".into();
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::Path, "shell.font.path"));
    raw.font_path = Some("/lib/font/a.otf".into());
    raw.font_source = "builtin".into();
    assert_eq!(validate(&raw).unwrap_err().code, C::FontSource);
    raw.font_source = "plan9".into();
    assert_eq!(validate(&raw).unwrap_err().code, C::Path);
    raw.font_path = Some("/lib/font/mono/regular.font".into());
    raw.font_size = 18;
    raw.font_antialias = true;
    let s = validate(&raw).unwrap();
    assert_eq!(s.shell.font.source, FontSource::Plan9);
    assert_eq!(s.shell.font.path.as_deref(), Some("/lib/font/mono/regular.font"));
    assert_eq!(s.to_raw(), raw);
}

#[test]
fn ttf_source_and_fallback_paths() {
    let fallbacks: Vec<String> =
        (0..8).map(|i| format!("/lib/font/fallback{i}.ttf")).collect();
    let mut raw = RawDesktopSettings {
        font_source: "ttf".into(),
        font_path: Some("/lib/font/JetBrainsMonoNerdFontMono-Regular.ttf".into()),
        font_fallback_paths: fallbacks.clone(),
        ..Default::default()
    };
    let s = validate(&raw).unwrap();
    assert_eq!(s.shell.font.source, FontSource::Ttf);
    assert_eq!(s.shell.font.source.as_str(), "ttf");
    assert_eq!(s.shell.font.path.as_deref(), Some("/lib/font/JetBrainsMonoNerdFontMono-Regular.ttf"));
    assert_eq!(s.shell.font.fallback_paths, fallbacks);
    assert_eq!(s.to_raw(), raw);

    raw.font_path = Some("/lib/font/face.otf".into());
    assert_eq!(validate(&raw).unwrap().shell.font.source, FontSource::Ttf);

    raw.font_fallback_paths.push("/lib/font/extra.ttf".into());
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::Path, "shell.font.fallbackPaths"));
    raw.font_fallback_paths.truncate(8);
    raw.font_fallback_paths[3] = "/lib/font/../bad.ttf".into();
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::Path, "shell.font.fallbackPaths[3]"));
}

#[test]
fn true_color_defaults_and_roundtrips() {
    let raw = RawDesktopSettings::default();
    assert!(raw.true_color);
    assert!(validate(&raw).unwrap().shell.true_color);
    let raw = RawDesktopSettings { true_color: false, ..Default::default() };
    let s = validate(&raw).unwrap();
    assert!(!s.shell.true_color);
    assert!(!s.to_raw().true_color);
}

#[test]
fn range_boundaries() {
    type Set = fn(&mut RawDesktopSettings, i64);
    let cases: &[(Set, i64, i64)] = &[
        (|r, v| r.theme_border_width = v, 0, 16),
        (|r, v| r.theme_window_corner_radius = v, 0, 256),
        (|r, v| r.theme_menu_corner_radius = v, 0, 64),
        (|r, v| r.theme_menu_item_corner_radius = v, 0, 32),
        (|r, v| r.theme_menu_item_gap = v, 0, 16),
        (|r, v| r.theme_menu_item_inset = v, 0, 16),
        (|r, v| r.theme_menu_item_bevel_thickness = v, 1, 8),
        (|r, v| r.theme_scrollbar_track_corner_radius = v, 0, 32),
        (|r, v| r.theme_scrollbar_thumb_corner_radius = v, 0, 32),
        (|r, v| r.shadow_offset_x = v, -128, 128),
        (|r, v| r.shadow_offset_y = v, -128, 128),
        (|r, v| r.shadow_radius = v, 0, 64),
        (|r, v| r.shadow_spread = v, 0, 32),
        (|r, v| r.shadow_opacity = v, 0, 100),
        (|r, v| r.opacity_focused = v, 0, 100),
        (|r, v| r.opacity_unfocused = v, 0, 100),
        (|r, v| r.font_scale = v, 1, 6),
        (|r, v| r.font_line_spacing = v, 0, 32),
        (|r, v| r.font_padding = v, 0, 32),
        (|r, v| r.chord_window_ms = v, 0, 250),
        (|r, v| r.chord_slop_px = v, 0, 32),
        (|r, v| r.ornaments_dwell_delay_ms = v, 0, 3_600_000),
        (|r, v| r.ornaments_growth_tick_ms = v, 10, 2000),
    ];
    for (i, (set, lo, hi)) in cases.iter().enumerate() {
        for (v, ok) in [
            (*lo, true),
            (*hi, true),
            (lo - 1, false),
            (hi + 1, false),
            (i64::MIN, false),
            (i64::MAX, false),
        ] {
            let mut raw = RawDesktopSettings::default();
            set(&mut raw, v);
            assert_eq!(validate(&raw).is_ok(), ok, "case {i} value {v}");
        }
    }
    for (v, ok) in
        [(0, true), (1, false), (5, false), (6, true), (96, true), (97, false), (-1, false)]
    {
        let raw = RawDesktopSettings { font_size: v, ..Default::default() };
        assert_eq!(validate(&raw).is_ok(), ok, "size {v}");
    }
}

#[test]
fn scroll_step_union() {
    let cases = [
        (RawScrollStep::Int(1), Some(ScrollStep::Lines(1))),
        (RawScrollStep::Int(i64::MAX), Some(ScrollStep::Lines(i64::MAX as u64))),
        (RawScrollStep::Int(0), None),
        (RawScrollStep::Int(-1), None),
        (RawScrollStep::Int(i64::MIN), None),
        (RawScrollStep::Str("page".into()), Some(ScrollStep::Page)),
        (RawScrollStep::Str("Page".into()), None),
        (RawScrollStep::Str("1".into()), None),
        (RawScrollStep::Str("".into()), None),
    ];
    for (step, want) in cases {
        let raw = RawDesktopSettings { scroll_lines_per_step: step.clone(), ..Default::default() };
        match want {
            Some(w) => {
                let s = validate(&raw).unwrap();
                assert_eq!(s.scroll.lines_per_step, w);
                assert_eq!(s.to_raw().scroll_lines_per_step, step);
            }
            None => assert_eq!(validate(&raw).unwrap_err().code, C::Scroll),
        }
    }
}

#[test]
fn fit_and_preset_spellings() {
    for fit in ["cover", "fill", "contain", "fit", "stretch", "center", "tile"] {
        let raw = RawDesktopSettings { background_fit: fit.into(), ..Default::default() };
        assert_eq!(validate(&raw).unwrap().to_raw().background_fit, fit);
    }
    for bad in ["Cover", "", "centre"] {
        let raw = RawDesktopSettings { background_fit: bad.into(), ..Default::default() };
        assert_eq!(validate(&raw).unwrap_err().code, C::Fit);
    }
    for preset in ["plan9-classic", "dark", "light"] {
        let raw = RawDesktopSettings { theme_preset: preset.into(), ..Default::default() };
        assert_eq!(validate(&raw).unwrap().to_raw().theme_preset, preset);
    }
    for w in ["normal", "bold"] {
        let raw = RawDesktopSettings { font_weight: w.into(), ..Default::default() };
        assert!(validate(&raw).is_ok());
    }
}

#[test]
fn colour_parse_edges() {
    let ok = [
        ("#abcdef", Rgba { r: 0xAB, g: 0xCD, b: 0xEF, a: 0xFF }),
        ("#ABCDEF", Rgba { r: 0xAB, g: 0xCD, b: 0xEF, a: 0xFF }),
        ("#AbCdEf12", Rgba { r: 0xAB, g: 0xCD, b: 0xEF, a: 0x12 }),
        ("#00000000", Rgba { r: 0, g: 0, b: 0, a: 0 }),
        ("#ffffffff", Rgba { r: 255, g: 255, b: 255, a: 255 }),
    ];
    for (s, want) in ok {
        let v = ColorValue::parse(s).unwrap();
        assert_eq!((v.raw.as_str(), v.rgba), (s, want));
        assert_eq!(Rgba::parse(s).unwrap(), want);
    }
    for bad in [
        "",
        "#",
        "abcdef",
        "#12345",
        "#1234567",
        "#123456789",
        "#12345g",
        "##12345",
        "#+12345",
        "# 12345",
        " #123456",
        "#123456 ",
        "#ａbcd",
        "0x123456",
        "#-1234567",
    ] {
        assert!(ColorValue::parse(bad).is_err(), "{bad:?}");
        let raw = RawDesktopSettings { background_color: Some(bad.into()), ..Default::default() };
        assert_eq!(validate(&raw).unwrap_err().code, C::Color, "{bad:?}");
    }
}

#[test]
fn colour_spelling_survives() {
    let mut raw = RawDesktopSettings::default();
    raw.theme_colors.insert(ColorRole::Cursor, "#ffCA68".into());
    raw.background_color = Some("#18252d".into());
    let s = validate(&raw).unwrap();
    assert_eq!(s.theme.colors[&ColorRole::Cursor].raw, "#ffCA68");
    assert_eq!(s.to_raw(), raw);
}

#[test]
fn guest_paths() {
    let long_ok = format!("/{}", "a".repeat(1023));
    let long_bad = format!("/{}", "a".repeat(1024));
    for p in
        ["/a", "/lib/wall/shore.png", "/a/.b", "/a/..b", "/a/b.", "/é", "/a#b", "/100%/x", &long_ok]
    {
        assert!(validate_guest_path(p), "{p:?}");
    }
    for p in [
        "", "/", "a", "a/b", "//a", "/a/", "/a//b", "/./a", "/a/.", "/a/..", "/../a", "/a\tb",
        "/a\x7f", "/a\nb", "/a\x00", &long_bad,
    ] {
        assert!(!validate_guest_path(p), "{p:?}");
        let raw =
            RawDesktopSettings { background_image: Some(p.to_string()), ..Default::default() };
        assert_eq!(validate(&raw).unwrap_err().code, C::Path, "{p:?}");
    }
    let mut font = format!("/{}", "f".repeat(1018));
    font.push_str(".font");
    assert_eq!(font.len(), 1024);
    let raw = RawDesktopSettings {
        font_source: "plan9".into(),
        font_path: Some(font),
        ..Default::default()
    };
    assert!(validate(&raw).is_ok());
}

#[test]
fn bindings_validate_into_settings() {
    let raw = RawDesktopSettings {
        mouse_bindings: vec!["ctrl+right=button2".into(), "left+right=middle".into()],
        ..Default::default()
    };
    let s = validate(&raw).unwrap();
    assert_eq!(s.mouse.bindings.len(), 2);
    assert_eq!(s.mouse.bindings[1].raw, "left+right=middle");
    assert_eq!(s.to_raw(), raw);
}


#[test]
fn window_bevel_requires_two_pixel_border() {
    for width in [0, 1] {
        let raw = RawDesktopSettings {
            theme_border_width: width,
            theme_window_bevel_enable: true,
            ..Default::default()
        };
        let err = validate(&raw).unwrap_err();
        assert_eq!((err.code, err.path.as_str()), (C::Border, "theme.borderWidth"));
        assert!(err.detail.contains("two pixels"), "{}", err.detail);
    }
    let raw = RawDesktopSettings {
        theme_border_width: 2,
        theme_window_bevel_enable: true,
        ..Default::default()
    };
    let s = validate(&raw).unwrap();
    assert!(s.theme.window_bevel);
    assert_eq!(s.theme.border_width, 2);
    let raw = RawDesktopSettings { theme_border_width: 1, ..Default::default() };
    assert!(!validate(&raw).unwrap().theme.window_bevel);
}

#[test]
fn ornament_enums_defaults_parse_and_roundtrip() {
    let themes = [
        (OrnamentTheme::Moss, "moss"),
        (OrnamentTheme::Pillars, "pillars"),
        (OrnamentTheme::Serifs, "serifs"),
        (OrnamentTheme::Filigree, "filigree"),
        (OrnamentTheme::ByLabel, "by-label"),
    ];
    for (value, text) in themes {
        assert_eq!(OrnamentTheme::parse(text), Some(value));
        assert_eq!(value.as_str(), text);
        let raw = RawDesktopSettings { ornaments_default_theme: text.into(), ..Default::default() };
        let s = validate(&raw).unwrap();
        assert_eq!(s.ornaments.default_theme, value);
        assert_eq!(s.to_raw(), raw);
    }
    for bad in ["", "Moss", "moss ", "by_label", "Serifs", "pillar"] {
        assert_eq!(OrnamentTheme::parse(bad), None, "{bad:?}");
    }
    assert_eq!(OrnamentTheme::default(), OrnamentTheme::ByLabel);

    let ledges = [
        (PillarLedges::Windows, "windows"),
        (PillarLedges::ScreenBottom, "screen-bottom"),
    ];
    for (value, text) in ledges {
        assert_eq!(PillarLedges::parse(text), Some(value));
        assert_eq!(value.as_str(), text);
        let raw = RawDesktopSettings { ornaments_pillar_ledges: text.into(), ..Default::default() };
        let s = validate(&raw).unwrap();
        assert_eq!(s.ornaments.pillar_ledges, value);
        assert_eq!(s.to_raw(), raw);
    }
    for bad in ["", "Windows", "screen_bottom", "screen bottom", "bottom"] {
        assert_eq!(PillarLedges::parse(bad), None, "{bad:?}");
    }
    assert_eq!(PillarLedges::default(), PillarLedges::Windows);

    let fades = [(PillarFade::BayerDither, "bayer-dither"), (PillarFade::SmoothAlpha, "smooth-alpha")];
    for (value, text) in fades {
        assert_eq!(PillarFade::parse(text), Some(value));
        assert_eq!(value.as_str(), text);
        let raw = RawDesktopSettings { ornaments_pillar_fade: text.into(), ..Default::default() };
        let s = validate(&raw).unwrap();
        assert_eq!(s.ornaments.pillar_fade, value);
        assert_eq!(s.to_raw(), raw);
    }
    for bad in ["", "BayerDither", "bayer_dither", "smooth alpha", "smooth"] {
        assert_eq!(PillarFade::parse(bad), None, "{bad:?}");
    }
    assert_eq!(PillarFade::default(), PillarFade::BayerDither);
}

#[test]
fn ornament_boundaries_and_dormant_settings_roundtrip() {
    for (dwell, tick) in [(0, 10), (3_600_000, 2000), (10_000, 125)] {
        let raw = RawDesktopSettings {
            ornaments_enable: true,
            ornaments_dwell_delay_ms: dwell,
            ornaments_growth_tick_ms: tick,
            ornaments_default_theme: "serifs".into(),
            ornaments_pillar_ledges: "screen-bottom".into(),
            ornaments_pillar_fade: "smooth-alpha".into(),
            ornaments_vine_sway: true,
            ..Default::default()
        };
        let s = validate(&raw).unwrap();
        assert_eq!(s.ornaments.dwell_delay_ms, dwell as u32);
        assert_eq!(s.ornaments.growth_tick_ms, tick as u32);
        assert_eq!(s.to_raw(), raw);
    }
    // Disabled is the default, but non-default dormant settings remain valid.
    let v = validate(&RawDesktopSettings::default()).unwrap();
    assert_eq!(v.ornaments, Ornaments::default());
    let raw = RawDesktopSettings {
        ornaments_enable: false,
        ornaments_dwell_delay_ms: 15000,
        ornaments_growth_tick_ms: 150,
        ..Default::default()
    };
    let s = validate(&raw).unwrap();
    assert!(!s.ornaments.enable);
    assert_eq!(s.ornaments.dwell_delay_ms, 15000);
    assert_eq!(s.ornaments.growth_tick_ms, 150);
    assert_eq!(s.to_raw(), raw);
}

#[test]
fn ornament_validation_order_and_booleans() {
    let mut raw = RawDesktopSettings {
        ornaments_dwell_delay_ms: 3_600_001,
        ornaments_growth_tick_ms: 9,
        ornaments_default_theme: "bogus".into(),
        ornaments_pillar_ledges: "bogus".into(),
        ornaments_pillar_fade: "bogus".into(),
        ..Default::default()
    };
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::OrnamentTiming, "ornaments.dwellDelayMs"));
    raw.ornaments_dwell_delay_ms = 10000;
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::OrnamentTiming, "ornaments.growthTickMs"));
    raw.ornaments_growth_tick_ms = 125;
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::OrnamentTheme, "ornaments.defaultTheme"));
    raw.ornaments_default_theme = "by-label".into();
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::OrnamentPillar, "ornaments.pillarLedges"));
    raw.ornaments_pillar_ledges = "windows".into();
    let err = validate(&raw).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (C::OrnamentPillar, "ornaments.pillarFade"));
    raw.ornaments_pillar_fade = "bayer-dither".into();
    let ok = validate(&raw).unwrap();
    assert_eq!(ok.ornaments, Ornaments::default());

    // Error codes sit after scroll validation and before startup windows.
    let mut ordering = RawDesktopSettings {
        scroll_lines_per_step: RawScrollStep::Int(0),
        ornaments_dwell_delay_ms: -1,
        ..Default::default()
    };
    assert_eq!(validate(&ordering).unwrap_err().code, C::Scroll);
    ordering.scroll_lines_per_step = RawScrollStep::Int(1);
    assert_eq!(validate(&ordering).unwrap_err().code, C::OrnamentTiming);

    // Booleans cannot fail semantic validation.
    for (enable, sway) in [(true, true), (true, false), (false, true), (false, false)] {
        let raw = RawDesktopSettings {
            ornaments_enable: enable,
            ornaments_vine_sway: sway,
            ..Default::default()
        };
        let s = validate(&raw).unwrap();
        assert_eq!((s.ornaments.enable, s.ornaments.vine_sway), (enable, sway));
    }
}

#[test]
fn appearance_geometry_roundtrips_raw_values() {
    let raw = RawDesktopSettings {
        theme_window_corner_radius: 10,
        theme_window_bevel_enable: true,
        theme_border_width: 4,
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
    let s = validate(&raw).unwrap();
    assert_eq!(s.theme.window_corner_radius, 10);
    assert!(s.theme.window_bevel);
    assert_eq!(s.theme.menu_corner_radius, 12);
    assert_eq!(s.theme.menu_item_corner_radius, 11);
    assert_eq!(s.theme.menu_item_gap, 4);
    assert_eq!(s.theme.menu_item_inset, 5);
    assert!(s.theme.menu_item_bevel);
    assert_eq!(s.theme.menu_item_bevel_thickness, 2);
    assert_eq!(s.theme.scrollbar_track_corner_radius, 5);
    assert_eq!(s.theme.scrollbar_thumb_corner_radius, 6);
    assert_eq!(s.to_raw(), raw);
}
