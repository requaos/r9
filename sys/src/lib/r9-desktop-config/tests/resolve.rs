use r9_desktop_config::{
    ColorRole, Fit, FontSpec, FontWeight, OrnamentTheme, Ornaments, Palette, PillarFade,
    PillarLedges, Preset, RawDesktopSettings, RawScrollStep, ResolvedDesktop, Rgba, ScrollStep,
    ShadowSpec, WallpaperSpec, resolve, validate,
};

// Verbatim rows of the design §2 palette table.
const TABLE: &str = "\
| `desktop` | 777777 | 181B20 | DDE4EA |
| `windowBg`, `windowBgUnfocused`, `windowFg`, `cursor` | FFFFFF = 000000 = | 22262D = E8EDF2 = | FFFFFF = 18222B = |
| `focusBorder`, `idleBorder` | 55AAAA 9EEEEE | 65C5BB 495563 | 287E89 A8C6CD |
| `scrollBg`, `scrollThumb`, `scrollRule` | CCCCCC 777777 888888 | 333B45 8297AB 566578 | DCE4E9 718795 9EAFBA |
| `menuBg`, `menuItemBg`, `menuBorder`, `menuHover`, `menuText`, `menuHoverText` | EAFFEA EAFFEA 448844 448844 000000 FFFFFF | 273139 273139 65C5BB 28665F E8EDF2 FFFFFF | F4FAF7 F4FAF7 357666 357666 18222B FFFFFF |
| `sweep`, `selectionBg`, `selectionFg` | DC3030 9EEEEE 000000 | FF796C 365E75 FFFFFF | BD3232 BAE4EC 18222B |
| `pointerFill`, `pointerOutline` | FFFFFF 000000 | FFFFFF 101317 | FFFFFF 18222B |
| `titleBg`, `titleFocused`, `titleIdle`, `gpuPlaceholder` | D6D6D6 0F766E 64748B 2A2A2A | 303943 65C5BB 9AACBD 181B20 | E6EEF2 287E89 586F7D DDE4EA |
| `vdbarBg`, `vdbarActive`, `vdbarTab`, `vdbarText`, `vdbarBadge` | 1F2938 2E7D32 3B4A5F FFFFFF 0B1220 | 11161B 28665F 394655 E8EDF2 070B10 | D2E0E7 92D5CC BACAD5 18222B 357666 |
";

fn design_table(column: usize) -> Vec<(String, Rgba)> {
    let mut out: Vec<(String, Rgba)> = Vec::new();
    for line in TABLE.lines() {
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        let keys: Vec<String> =
            cells[0].split(',').map(|k| k.trim().trim_matches('`').to_string()).collect();
        let values: Vec<&str> = cells[column + 1].split_whitespace().collect();
        assert_eq!(keys.len(), values.len());
        for (k, v) in keys.into_iter().zip(values) {
            let rgba = if v == "=" {
                out.last().unwrap().1
            } else {
                Rgba::parse(&format!("#{v}")).unwrap()
            };
            out.push((k, rgba));
        }
    }
    out
}

fn resolved_with(f: impl FnOnce(&mut RawDesktopSettings)) -> ResolvedDesktop {
    let mut raw = RawDesktopSettings::default();
    f(&mut raw);
    resolve(&validate(&raw).unwrap())
}

#[test]
fn every_role_of_every_preset_matches_design() {
    for (col, (preset, name)) in
        [(Preset::Plan9Classic, "plan9-classic"), (Preset::Dark, "dark"), (Preset::Light, "light")]
            .into_iter()
            .enumerate()
    {
        let table = design_table(col);
        assert_eq!(table.len(), ColorRole::COUNT);
        let palette = Palette::preset(preset);
        let via_resolve = resolved_with(|r| r.theme_preset = name.into()).palette;
        assert_eq!(via_resolve, palette);
        for (key, want) in table {
            let role = ColorRole::from_key(&key).unwrap();
            assert_eq!(palette.get(role), want, "{name} {key}");
        }
    }
}

#[test]
fn default_resolved_is_classic() {
    let d = ResolvedDesktop::default();
    assert_eq!(d.palette, Palette::preset(Preset::Plan9Classic));
    assert_eq!(d.border_width, 4);
    assert_eq!(d.window_corner_radius, 0);
    assert!(!d.window_bevel);
    assert_eq!(d.menu_corner_radius, 0);
    assert_eq!(d.menu_item_corner_radius, 0);
    assert_eq!(d.menu_item_gap, 0);
    assert_eq!(d.menu_item_inset, 0);
    assert!(!d.menu_item_bevel);
    assert_eq!(d.menu_item_bevel_thickness, 1);
    assert_eq!(d.scrollbar_track_corner_radius, 0);
    assert_eq!(d.scrollbar_thumb_corner_radius, 0);
    assert_eq!(d.shadow, None);
    assert_eq!((d.opacity_focused, d.opacity_unfocused), (100, 100));
    assert_eq!(d.wallpaper, None);
    assert_eq!(
        d.font,
        FontSpec::Builtin {
            scale: 2,
            size: 0,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Normal,
            antialias: false
        }
    );
    assert!(d.true_color);
    assert!(d.input.bindings.is_empty());
    assert_eq!((d.input.chord_window_ms, d.input.chord_slop_px), (55, 4));
    assert_eq!(d.input.lines_per_step, ScrollStep::Lines(1));
    assert!(!d.input.invert && d.input.follows_pointer && d.input.wheel_enable);
    assert_eq!(d.ornaments, Ornaments::default());
    assert!(!d.ornaments.enable);
    assert_eq!(d.ornaments.dwell_delay_ms, 10000);
    assert_eq!(d.ornaments.growth_tick_ms, 125);
    assert_eq!(d.ornaments.default_theme, OrnamentTheme::ByLabel);
    assert_eq!(d.ornaments.pillar_ledges, PillarLedges::Windows);
    assert_eq!(d.ornaments.pillar_fade, PillarFade::BayerDither);
    assert!(!d.ornaments.vine_sway);
}

#[test]
fn null_roles_follow_resolved_values() {
    let p = resolved_with(|r| {
        r.theme_colors.insert(ColorRole::WindowBg, "#102030".into());
        r.theme_colors.insert(ColorRole::WindowFg, "#a0b0c0".into());
    })
    .palette;
    assert_eq!(p.get(ColorRole::WindowBgUnfocused), Rgba::from_rgb24(0x102030));
    assert_eq!(p.get(ColorRole::Cursor), Rgba::from_rgb24(0xA0B0C0));

    let p = resolved_with(|r| {
        r.theme_preset = "dark".into();
        r.theme_colors.insert(ColorRole::WindowBg, "#10203080".into());
        r.theme_colors.insert(ColorRole::WindowBgUnfocused, "#01020304".into());
        r.theme_colors.insert(ColorRole::Cursor, "#FFCA68".into());
    })
    .palette;
    assert_eq!(p.get(ColorRole::WindowBg), Rgba { r: 0x10, g: 0x20, b: 0x30, a: 0x80 });
    assert_eq!(p.get(ColorRole::WindowBgUnfocused), Rgba { r: 1, g: 2, b: 3, a: 4 });
    assert_eq!(p.get(ColorRole::Cursor), Rgba::from_rgb24(0xFFCA68));
    assert_eq!(p.get(ColorRole::WindowFg), Rgba::from_rgb24(0xE8EDF2));
}

#[test]
fn desktop_precedence_and_flattening() {
    let p = resolved_with(|r| {
        r.theme_colors.insert(ColorRole::Desktop, "#334455".into());
    })
    .palette;
    assert_eq!(p.get(ColorRole::Desktop), Rgba::from_rgb24(0x334455));

    let p = resolved_with(|r| {
        r.theme_colors.insert(ColorRole::Desktop, "#334455".into());
        r.background_color = Some("#18252D".into());
    })
    .palette;
    assert_eq!(p.get(ColorRole::Desktop), Rgba::from_rgb24(0x18252D));

    // (255*128 + 0x77*127 + 127) / 255 = 187 over the classic 777777.
    let p = resolved_with(|r| {
        r.theme_colors.insert(ColorRole::Desktop, "#000000".into());
        r.background_color = Some("#FFFFFF80".into());
    })
    .palette;
    assert_eq!(p.get(ColorRole::Desktop), Rgba::from_rgb24(0xBBBBBB));
    assert!(p.get(ColorRole::Desktop).is_opaque());

    let p = resolved_with(|r| {
        r.theme_preset = "dark".into();
        r.theme_colors.insert(ColorRole::Desktop, "#FFFFFF00".into());
    })
    .palette;
    assert_eq!(p.get(ColorRole::Desktop), Rgba::from_rgb24(0x181B20));
    let other_roles_unchanged =
        p.0.iter().zip(Palette::preset(Preset::Dark).0.iter()).skip(1).all(|(a, b)| a == b);
    assert!(other_roles_unchanged);
}

#[test]
fn translucent_non_desktop_roles_keep_alpha() {
    let p = resolved_with(|r| {
        r.theme_colors.insert(ColorRole::MenuBg, "#11223344".into());
    })
    .palette;
    assert_eq!(p.get(ColorRole::MenuBg), Rgba { r: 0x11, g: 0x22, b: 0x33, a: 0x44 });
}

#[test]
fn shadow_alpha_rounding() {
    let shadow = |enable: bool, color: &str, opacity: i64| {
        let color = color.to_string();
        resolved_with(move |r| {
            r.shadow_enable = enable;
            r.shadow_color = color;
            r.shadow_opacity = opacity;
            r.shadow_offset_x = -3;
            r.shadow_radius = 10;
            r.shadow_spread = 1;
        })
        .shadow
    };
    assert_eq!(
        shadow(true, "#051020CC", 40),
        Some(ShadowSpec {
            offset_x: -3,
            offset_y: 6,
            radius: 10,
            spread: 1,
            color: Rgba { r: 5, g: 0x10, b: 0x20, a: 82 }
        })
    );
    assert_eq!(shadow(true, "#000000", 35).unwrap().color.a, 89);
    assert_eq!(shadow(true, "#000000", 100).unwrap().color.a, 255);
    assert_eq!(shadow(false, "#000000", 100), None);
    assert_eq!(shadow(true, "#000000", 0), None);
    assert_eq!(shadow(true, "#00000000", 100), None);
    assert_eq!(shadow(true, "#00000001", 49), None);
    assert_eq!(shadow(true, "#00000001", 50).unwrap().color.a, 1);
}

#[test]
fn wallpaper_fit_resolves_to_five_modes() {
    for (raw, want) in [
        ("cover", Fit::Cover),
        ("fill", Fit::Cover),
        ("contain", Fit::Contain),
        ("fit", Fit::Contain),
        ("stretch", Fit::Stretch),
        ("center", Fit::Center),
        ("tile", Fit::Tile),
    ] {
        let d = resolved_with(|r| {
            r.background_image = Some("/lib/wall/shore.png".into());
            r.background_fit = raw.into();
        });
        assert_eq!(
            d.wallpaper,
            Some(WallpaperSpec { path: "/lib/wall/shore.png".into(), fit: want })
        );
    }
    assert_eq!(resolved_with(|r| r.background_fit = "tile".into()).wallpaper, None);
}

#[test]
fn font_input_and_window_settings() {
    let d = resolved_with(|r| {
        r.font_source = "plan9".into();
        r.font_path = Some("/lib/font/mono/regular.font".into());
        r.font_size = 18;
        r.font_weight = "bold".into();
        r.font_antialias = true;
        r.theme_border_width = 0;
        r.opacity_focused = 90;
        r.opacity_unfocused = 0;
        r.mouse_bindings = vec!["meta+left=paste".into(), "ctrl+right=button2".into()];
        r.chord_window_ms = 0;
        r.chord_slop_px = 32;
        r.scroll_lines_per_step = RawScrollStep::Str("page".into());
        r.scroll_invert = true;
        r.scroll_follows_pointer = false;
        r.scroll_wheel_enable = false;
    });
    assert_eq!(
        d.font,
        FontSpec::Plan9 {
            path: "/lib/font/mono/regular.font".into(),
            scale: 2,
            size: 18,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Bold,
            antialias: true
        }
    );
    assert_eq!(d.border_width, 0);
    assert_eq!((d.opacity_focused, d.opacity_unfocused), (90, 0));
    let raws: Vec<&str> = d.input.bindings.iter().map(|b| b.raw.as_str()).collect();
    assert_eq!(raws, ["meta+left=paste", "ctrl+right=button2"]);
    assert_eq!(d.input.bindings[0].target.0, 5);
    assert_eq!((d.input.chord_window_ms, d.input.chord_slop_px), (0, 32));
    assert_eq!(d.input.lines_per_step, ScrollStep::Page);
    assert!(d.input.invert && !d.input.follows_pointer && !d.input.wheel_enable);
}

#[test]
fn ttf_font_and_true_color_resolve() {
    let d = resolved_with(|r| {
        r.font_source = "ttf".into();
        r.font_path = Some("/lib/font/mono.ttf".into());
        r.font_fallback_paths = vec!["/lib/font/symbols.ttf".into(), "/lib/font/emoji.otf".into()];
        r.font_size = 16;
        r.font_weight = "bold".into();
        r.font_antialias = true;
        r.true_color = false;
    });
    assert_eq!(
        d.font,
        FontSpec::Ttf {
            path: "/lib/font/mono.ttf".into(),
            fallback_paths: vec!["/lib/font/symbols.ttf".into(), "/lib/font/emoji.otf".into()],
            scale: 2,
            size: 16,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Bold,
            antialias: true,
        }
    );
    assert!(!d.true_color);
    assert!(resolved_with(|r| r.true_color = true).true_color);
}


#[test]
fn menu_item_bg_inherits_resolved_menu_bg_and_overrides_independently() {
    for (preset, name) in [(Preset::Plan9Classic, "plan9-classic"), (Preset::Dark, "dark"), (Preset::Light, "light")] {
        let p = Palette::preset(preset);
        assert_eq!(p.get(ColorRole::MenuItemBg), p.get(ColorRole::MenuBg), "{name}");
        let d = resolved_with(|r| {
            r.theme_preset = name.into();
            r.theme_colors.insert(ColorRole::MenuBg, "#112233".into());
        });
        assert_eq!(d.palette.get(ColorRole::MenuItemBg), Rgba::from_rgb24(0x112233), "{name}");
        let d = resolved_with(|r| {
            r.theme_preset = name.into();
            r.theme_colors.insert(ColorRole::MenuBg, "#112233".into());
            r.theme_colors.insert(ColorRole::MenuItemBg, "#445566".into());
        });
        assert_eq!(d.palette.get(ColorRole::MenuItemBg), Rgba::from_rgb24(0x445566), "{name}");
    }
}

#[test]
fn ornaments_resolve_verbatim() {
    let raw = RawDesktopSettings {
        ornaments_enable: true,
        ornaments_dwell_delay_ms: 3600000,
        ornaments_growth_tick_ms: 2000,
        ornaments_default_theme: "filigree".into(),
        ornaments_pillar_ledges: "screen-bottom".into(),
        ornaments_pillar_fade: "smooth-alpha".into(),
        ornaments_vine_sway: true,
        ..Default::default()
    };
    let settings = validate(&raw).unwrap();
    let d = resolve(&settings);
    assert_eq!(
        d.ornaments,
        Ornaments {
            enable: true,
            dwell_delay_ms: 3_600_000,
            growth_tick_ms: 2000,
            default_theme: OrnamentTheme::Filigree,
            pillar_ledges: PillarLedges::ScreenBottom,
            pillar_fade: PillarFade::SmoothAlpha,
            vine_sway: true,
        }
    );
    assert_eq!(d.ornaments, settings.ornaments);
    assert_eq!(d, resolve(&settings));
}

#[test]
fn appearance_geometry_resolves_verbatim() {
    let d = resolved_with(|r| {
        r.theme_window_corner_radius = 12;
        r.theme_window_bevel_enable = true;
        r.theme_border_width = 4;
        r.theme_menu_corner_radius = 14;
        r.theme_menu_item_corner_radius = 11;
        r.theme_menu_item_gap = 4;
        r.theme_menu_item_inset = 5;
        r.theme_menu_item_bevel_enable = true;
        r.theme_menu_item_bevel_thickness = 2;
        r.theme_scrollbar_track_corner_radius = 6;
        r.theme_scrollbar_thumb_corner_radius = 6;
    });
    assert_eq!(d.window_corner_radius, 12);
    assert!(d.window_bevel);
    assert_eq!(d.menu_corner_radius, 14);
    assert_eq!(d.menu_item_corner_radius, 11);
    assert_eq!(d.menu_item_gap, 4);
    assert_eq!(d.menu_item_inset, 5);
    assert!(d.menu_item_bevel);
    assert_eq!(d.menu_item_bevel_thickness, 2);
    assert_eq!(d.scrollbar_track_corner_radius, 6);
    assert_eq!(d.scrollbar_thumb_corner_radius, 6);
}
