//! Shared theme: classic parity, all 30 roles, presets, geometry/effects,
//! `from_desktop` and shared colour/bevel helpers.

use r9_desktop_config::{
    ColorRole, DesktopSettings, Fit, FontSpec, FontWeight, InputSpec, Palette, Preset,
    RawDesktopSettings, RawScrollStep, ResolvedDesktop, Rgba, ScrollStep, ShadowSpec,
    WallpaperSpec, resolve, validate,
};
use r9_draw::Color;
use r9_gpui::theme::{
    CLASSIC_BORDER_WIDTH, Theme, bevel_highlight, bevel_shadow, to_draw_color, upload_rgba,
};

fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba::rgb(r, g, b)
}

fn resolved(palette: Palette, border_width: u32) -> ResolvedDesktop {
    ResolvedDesktop { palette, border_width, ..ResolvedDesktop::default() }
}

/// Every role distinct in every channel so a crossed wire cannot pass.
fn distinct_palette() -> Palette {
    let mut roles = [Rgba::rgb(0, 0, 0); ColorRole::COUNT];
    for (i, slot) in roles.iter_mut().enumerate() {
        let i = i as u8;
        *slot = Rgba { r: 10 + i, g: 100 + i, b: 200 - i, a: 255 - i };
    }
    Palette(roles)
}

/// The `COL_*` values in rio's `desktop.rs`, by literal.
const NATIVE: &[(&str, ColorRole, Rgba)] = &[
    ("COL_DESKTOP", ColorRole::Desktop, Rgba::rgb(119, 119, 119)),
    ("COL_FOCUS_BORDER", ColorRole::FocusBorder, Rgba::rgb(85, 170, 170)),
    ("COL_IDLE_BORDER", ColorRole::IdleBorder, Rgba::rgb(158, 238, 238)),
    ("COL_WIN_BG", ColorRole::WindowBg, Rgba::rgb(255, 255, 255)),
    ("COL_WIN_FG", ColorRole::WindowFg, Rgba::rgb(0, 0, 0)),
    ("COL_SCROLL_BG", ColorRole::ScrollBg, Rgba::rgb(204, 204, 204)),
    ("COL_SCROLL_THUMB", ColorRole::ScrollThumb, Rgba::rgb(119, 119, 119)),
    ("COL_SCROLL_RULE", ColorRole::ScrollRule, Rgba::rgb(136, 136, 136)),
    ("COL_MENU_BG", ColorRole::MenuBg, Rgba::rgb(234, 255, 234)),
    ("COL_MENU_BORDER", ColorRole::MenuBorder, Rgba::rgb(68, 136, 68)),
    ("COL_MENU_HOVER", ColorRole::MenuHover, Rgba::rgb(68, 136, 68)),
    ("COL_MENU_TEXT", ColorRole::MenuText, Rgba::rgb(0, 0, 0)),
    ("COL_SWEEP", ColorRole::Sweep, Rgba::rgb(220, 48, 48)),
];

#[test]
fn classic_equals_every_native_col_constant() {
    let t = Theme::classic();
    for &(name, role, want) in NATIVE {
        assert_eq!(t.rgba(role), want, "{name}");
    }
}

#[test]
fn classic_equals_plan9_classic_palette_and_border_four() {
    let t = Theme::classic();
    let preset = Palette::preset(Preset::Plan9Classic);
    for &role in ColorRole::ALL {
        assert_eq!(t.rgba(role), preset.get(role), "{}", role.key());
        assert_eq!(t.color(role), to_draw_color(preset.get(role)));
    }
    assert_eq!(t.palette, preset);
    assert_eq!(t.border_width, 4);
    assert_eq!(t.border_width, CLASSIC_BORDER_WIDTH);
    assert_eq!(Theme::default(), t);
}

#[test]
fn classic_covers_native_literals_and_extended_roles() {
    let t = Theme::classic();
    assert_eq!(t.rgba(ColorRole::MenuHoverText), rgb(255, 255, 255));
    assert_eq!(t.rgba(ColorRole::Cursor), t.rgba(ColorRole::WindowFg));
    assert_eq!(upload_rgba(t.rgba(ColorRole::PointerFill)), [255, 255, 255, 255]);
    assert_eq!(upload_rgba(t.rgba(ColorRole::PointerOutline)), [0, 0, 0, 255]);
    assert_eq!(t.rgba(ColorRole::WindowBgUnfocused), t.rgba(ColorRole::WindowBg));
    let want = [
        (ColorRole::SelectionBg, 0x9EEEEE),
        (ColorRole::SelectionFg, 0x000000),
        (ColorRole::TitleBg, 0xD6D6D6),
        (ColorRole::TitleFocused, 0x0F766E),
        (ColorRole::TitleIdle, 0x64748B),
        (ColorRole::GpuPlaceholder, 0x2A2A2A),
        (ColorRole::VdbarBg, 0x1F2938),
        (ColorRole::VdbarActive, 0x2E7D32),
        (ColorRole::VdbarTab, 0x3B4A5F),
        (ColorRole::VdbarText, 0xFFFFFF),
        (ColorRole::VdbarBadge, 0x0B1220),
    ];
    for (role, rgb24) in want {
        assert_eq!(t.rgba(role), Rgba::from_rgb24(rgb24), "{}", role.key());
    }
}

#[test]
fn every_role_reaches_its_accessor_from_a_custom_palette() {
    let p = distinct_palette();
    let t = Theme::from_resolved(&resolved(p.clone(), 9));
    for &role in ColorRole::ALL {
        assert_eq!(t.rgba(role), p.get(role), "{}", role.key());
        assert_eq!(t.color(role), to_draw_color(p.get(role)), "{}", role.key());
    }
    assert_eq!(t.palette, p);
    assert_eq!(t.border_width, 9);
}

#[test]
fn dark_and_light_presets_color_every_role() {
    let classic = Theme::classic();
    for (preset, name) in [(Preset::Dark, "dark"), (Preset::Light, "light")] {
        let mut settings = DesktopSettings::default();
        settings.theme.preset = preset;
        let t = Theme::from_desktop(&settings);
        let palette = Palette::preset(preset);
        for &role in ColorRole::ALL {
            assert_eq!(t.rgba(role), palette.get(role), "{name} {}", role.key());
        }
        assert_ne!(t, classic, "{name} must differ from classic");
        assert_eq!(t.border_width, 4);
    }
}

#[test]
fn focus_selectors_pick_the_right_role() {
    let p = distinct_palette();
    let t = Theme::from_resolved(&resolved(p.clone(), 4));
    assert_eq!(t.border(true), p.get(ColorRole::FocusBorder));
    assert_eq!(t.border(false), p.get(ColorRole::IdleBorder));
    assert_eq!(t.window_background(true), p.get(ColorRole::WindowBg));
    assert_eq!(t.window_background(false), p.get(ColorRole::WindowBgUnfocused));
    assert_eq!(t.title_label(true), p.get(ColorRole::TitleFocused));
    assert_eq!(t.title_label(false), p.get(ColorRole::TitleIdle));
}

#[test]
fn geometry_bevel_radius_effects_font_and_input_map_from_resolved() {
    let mut r = ResolvedDesktop::default();
    r.palette = Palette::preset(Preset::Dark);
    r.border_width = 7;
    r.window_corner_radius = 12;
    r.window_bevel = true;
    r.menu_corner_radius = 9;
    r.menu_item_corner_radius = 5;
    r.menu_item_gap = 3;
    r.menu_item_inset = 4;
    r.menu_item_bevel = true;
    r.menu_item_bevel_thickness = 2;
    r.scrollbar_track_corner_radius = 6;
    r.scrollbar_thumb_corner_radius = 7;
    r.shadow = Some(ShadowSpec {
        offset_x: 6,
        offset_y: -4,
        radius: 10,
        spread: 2,
        color: Rgba { a: 0x80, ..Rgba::rgb(0, 0, 0) },
    });
    r.opacity_focused = 85;
    r.opacity_unfocused = 55;
    r.wallpaper = Some(WallpaperSpec { path: "/lib/wallpaper.rgba".into(), fit: Fit::Tile });
    r.font = FontSpec::Ttf {
        path: "/lib/font/ttf/Custom.ttf".into(),
        fallback_paths: vec!["/lib/font/ttf/Fallback.ttf".into()],
        scale: 3,
        size: 18,
        line_spacing: 4,
        padding: 8,
        weight: FontWeight::Bold,
        antialias: false,
    };
    r.true_color = false;
    r.input = InputSpec {
        bindings: Vec::new(),
        chord_window_ms: 77,
        chord_slop_px: 6,
        lines_per_step: ScrollStep::Lines(4),
        invert: true,
        follows_pointer: false,
        wheel_enable: false,
    };

    let t = Theme::from_resolved(&r);
    assert_eq!(t.palette, r.palette);
    assert_eq!(t.border_width, 7);
    assert_eq!(t.window_corner_radius, 12);
    assert!(t.window_bevel);
    assert_eq!(t.menu_corner_radius, 9);
    assert_eq!(t.menu_item_corner_radius, 5);
    assert_eq!(t.menu_item_gap, 3);
    assert_eq!(t.menu_item_inset, 4);
    assert!(t.menu_item_bevel);
    assert_eq!(t.menu_item_bevel_thickness, 2);
    assert_eq!(t.scrollbar_track_corner_radius, 6);
    assert_eq!(t.scrollbar_thumb_corner_radius, 7);
    assert_eq!(t.shadow, r.shadow);
    assert_eq!(t.opacity_focused, 85);
    assert_eq!(t.opacity_unfocused, 55);
    assert_eq!(t.wallpaper, r.wallpaper);
    assert_eq!(t.font, r.font);
    assert!(!t.true_color);
    assert_eq!(t.input, r.input);
}

#[test]
fn from_desktop_resolves_settings_and_matches_from_resolved() {
    let mut raw = RawDesktopSettings::default();
    raw.theme_preset = "dark".into();
    raw.theme_border_width = 6;
    raw.theme_window_corner_radius = 10;
    raw.theme_menu_corner_radius = 4;
    raw.theme_colors.insert(ColorRole::WindowBg, "#112233".into());
    raw.background_color = Some("#445566".into());
    raw.shadow_enable = true;
    raw.opacity_focused = 90;
    raw.font_source = "ttf".into();
    raw.font_path = Some("/lib/font/ttf/Custom.ttf".into());
    raw.font_fallback_paths = vec!["/lib/font/ttf/Fallback.ttf".into()];
    raw.true_color = false;
    raw.scroll_lines_per_step = RawScrollStep::Str("page".into());
    raw.scroll_invert = true;
    let settings = validate(&raw).unwrap();

    let t = Theme::from_desktop(&settings);
    let r = resolve(&settings);
    assert_eq!(t, Theme::from_resolved(&r));
    assert_eq!(t.rgba(ColorRole::WindowBg), Rgba::from_rgb24(0x112233));
    assert_eq!(t.rgba(ColorRole::Desktop), Rgba::from_rgb24(0x445566));
    assert_eq!(t.border_width, 6);
    assert_eq!(t.window_corner_radius, 10);
    assert_eq!(t.menu_corner_radius, 4);
    assert_eq!(t.opacity_focused, 90);
    assert!(t.shadow.is_some());
    assert!(!t.true_color);
    assert!(matches!(t.font, FontSpec::Ttf { .. }));
    assert!(matches!(t.input.lines_per_step, ScrollStep::Page));
    assert!(t.input.invert);

    assert_eq!(Theme::from_desktop(&DesktopSettings::default()), Theme::classic());
}

#[test]
fn contrast_text_picks_readable_black_or_white() {
    let t = Theme::classic();
    assert_eq!(t.contrast_text(rgb(255, 255, 255)), rgb(0, 0, 0));
    assert_eq!(t.contrast_text(rgb(0, 0, 0)), rgb(255, 255, 255));
    assert_eq!(t.contrast_text(rgb(0x10, 0x10, 0x10)), rgb(255, 255, 255));
    assert_eq!(t.contrast_text(rgb(0xE8, 0xED, 0xF2)), rgb(0, 0, 0));
    // A mid-dark accent gets white; a bright accent gets black.
    assert_eq!(t.contrast_text(Rgba::from_rgb24(0x0F766E)), rgb(255, 255, 255));
    assert_eq!(t.contrast_text(Rgba::from_rgb24(0x55AAAA)), rgb(0, 0, 0));
}

#[test]
fn bevel_helpers_mix_35_percent_and_preserve_alpha() {
    let c = Rgba { r: 100, g: 200, b: 50, a: 128 };
    assert_eq!(bevel_highlight(c), Rgba { r: 154, g: 219, b: 122, a: 128 });
    assert_eq!(bevel_shadow(c), Rgba { r: 65, g: 130, b: 33, a: 128 });
    assert_eq!(Theme::bevel_highlight(c), bevel_highlight(c));
    assert_eq!(Theme::bevel_shadow(c), bevel_shadow(c));
    assert_eq!(bevel_highlight(rgb(255, 255, 255)), rgb(255, 255, 255));
    assert_eq!(bevel_shadow(rgb(0, 0, 0)), rgb(0, 0, 0));
}

#[test]
fn color_helpers_pack_rrggbbaa_and_rgba_bytes() {
    let c = Rgba { r: 0x11, g: 0x22, b: 0x33, a: 0x44 };
    assert_eq!(to_draw_color(c), Color(0x1122_3344));
    assert_eq!(to_draw_color(rgb(255, 0, 0)), Color::RED);
    assert_eq!(to_draw_color(rgb(255, 255, 255)), Color::WHITE);
    assert_eq!(to_draw_color(rgb(0, 0, 0)), Color::BLACK);
    assert_eq!(upload_rgba(c), [0x11, 0x22, 0x33, 0x44]);
    assert_eq!(upload_rgba(rgb(255, 0, 0)), [255, 0, 0, 255]);
}
