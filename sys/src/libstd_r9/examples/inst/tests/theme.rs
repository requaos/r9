//! Installer theme projection tests: shared role mapping for classic, dark,
//! light and custom palettes, geometry clamps, derived tints and the default
//! classic builtin font.

use std::rc::Rc;

use inst::widget::text::{CELL_H, CELL_W, TextPainter};
use inst::widget::theme::{
    DANGER_TINT_PERCENT, EDITOR_CANVAS_TINT_PERCENT, EDITOR_TINT_PERCENT,
    EDITOR_WINDOW_TINT_PERCENT, HEADER_TINT_PERCENT, INPUT_TINT_PERCENT, MAX_BEVEL_THICKNESS,
    MAX_CONTROL_RADIUS, MAX_INNER_BORDER_WIDTH, MAX_ITEM_GAP, MAX_ITEM_INSET, MAX_PANEL_RADIUS,
    MAX_SCROLLBAR_RADIUS, OK_TINT_PERCENT, OVERLAY_ALPHA, SURFACE_TINT_PERCENT, Theme, mix_rgba,
};
use r9_font::{
    DEFAULT_FALLBACK_PATH, DEFAULT_FONT_PATH, DEFAULT_NATIVE_PX, UiFont,
};
use r9_gpui::atlas::GlyphAtlas;
use r9_gpui::theme::{Theme as SharedTheme, to_draw_color};
use r9_nixcfg::r9_desktop_config::{
    ColorRole, DesktopSettings, FontSpec, FontWeight, Preset, RawDesktopSettings, Rgba, validate,
};

fn assert_mapping(theme: &Theme, shared: &SharedTheme) {
    let color = |role| shared.color(role);
    let rgba = |role| shared.rgba(role);
    assert_eq!(theme.bg, color(ColorRole::WindowBg), "bg");
    assert_eq!(theme.sidebar_bg, color(ColorRole::TitleBg), "sidebar_bg");
    assert_eq!(theme.panel, color(ColorRole::MenuBg), "panel");
    assert_eq!(theme.card, color(ColorRole::MenuItemBg), "card");
    assert_eq!(theme.text, color(ColorRole::WindowFg), "text");
    assert_eq!(theme.muted, color(ColorRole::TitleIdle), "muted");
    assert_eq!(theme.accent, color(ColorRole::FocusBorder), "accent");
    assert_eq!(theme.border, color(ColorRole::IdleBorder), "border");
    assert_eq!(theme.ok, color(ColorRole::MenuHover), "ok");
    assert_eq!(theme.warn, color(ColorRole::Sweep), "warn");
    assert_eq!(theme.focus_bg, color(ColorRole::SelectionBg), "focus_bg");
    assert_eq!(theme.selected_bg, color(ColorRole::SelectionBg), "selected_bg");
    assert_eq!(theme.scrollbar_track, color(ColorRole::ScrollBg), "scrollbar_track");
    assert_eq!(theme.scrollbar_thumb, color(ColorRole::ScrollThumb), "scrollbar_thumb");

    let window_bg = rgba(ColorRole::WindowBg);
    let title_bg = rgba(ColorRole::TitleBg);
    let menu_bg = rgba(ColorRole::MenuBg);
    let idle_border = rgba(ColorRole::IdleBorder);
    assert_eq!(
        theme.danger_bg,
        to_draw_color(mix_rgba(window_bg, rgba(ColorRole::Sweep), DANGER_TINT_PERCENT)),
        "danger_bg"
    );
    assert_eq!(
        theme.status_ok_bg,
        to_draw_color(mix_rgba(window_bg, rgba(ColorRole::MenuHover), OK_TINT_PERCENT)),
        "status_ok_bg"
    );
    assert_eq!(
        theme.input_bg,
        to_draw_color(mix_rgba(window_bg, idle_border, INPUT_TINT_PERCENT)),
        "input_bg"
    );
    assert_eq!(
        theme.surface_bg,
        to_draw_color(mix_rgba(window_bg, idle_border, SURFACE_TINT_PERCENT)),
        "surface_bg"
    );
    assert_eq!(
        theme.header_bg,
        to_draw_color(mix_rgba(window_bg, menu_bg, HEADER_TINT_PERCENT)),
        "header_bg"
    );
    assert_eq!(
        theme.editor_bg,
        to_draw_color(mix_rgba(window_bg, title_bg, EDITOR_TINT_PERCENT)),
        "editor_bg"
    );
    assert_eq!(
        theme.editor_canvas_bg,
        to_draw_color(mix_rgba(window_bg, title_bg, EDITOR_CANVAS_TINT_PERCENT)),
        "editor_canvas_bg"
    );
    let editor_window_bg = mix_rgba(menu_bg, title_bg, EDITOR_WINDOW_TINT_PERCENT);
    assert_eq!(theme.editor_window_bg, to_draw_color(editor_window_bg), "editor_window_bg");
    assert_eq!(
        theme.editor_window_fg,
        to_draw_color(shared.contrast_text(editor_window_bg)),
        "editor_window_fg"
    );
    assert_eq!(
        theme.overlay,
        to_draw_color(Rgba { a: OVERLAY_ALPHA, ..title_bg }),
        "overlay"
    );
    assert_eq!(
        theme.on_accent,
        to_draw_color(shared.contrast_text(rgba(ColorRole::FocusBorder))),
        "on_accent"
    );
    assert_eq!(
        theme.on_warn,
        to_draw_color(shared.contrast_text(rgba(ColorRole::Sweep))),
        "on_warn"
    );
    assert_eq!(
        theme.on_ok,
        to_draw_color(shared.contrast_text(rgba(ColorRole::MenuHover))),
        "on_ok"
    );
    assert_eq!(
        theme.on_selection,
        to_draw_color(shared.contrast_text(rgba(ColorRole::SelectionBg))),
        "on_selection"
    );
}

#[test]
fn classic_maps_every_shared_role_and_default_geometry() {
    let shared = SharedTheme::classic();
    let theme = Theme::from_shared(&shared);
    assert_mapping(&theme, &shared);
    assert_eq!(theme, Theme::classic());
    assert_eq!(theme, Theme::default());
    assert_eq!(theme.panel_radius, 0.0);
    assert_eq!(theme.control_radius, 0.0);
    assert_eq!(theme.border_width, shared.border_width as f32);
    assert_eq!(theme.item_gap, 0);
    assert_eq!(theme.item_inset, 0);
    assert_eq!(theme.scrollbar_track_radius, 0.0);
    assert_eq!(theme.scrollbar_thumb_radius, 0.0);
    assert!(!theme.window_bevel);
    assert!(!theme.item_bevel);
    assert_eq!(theme.shadow, None);
    assert_eq!(Theme::from_desktop(&DesktopSettings::default()), Theme::classic());
}

#[test]
fn dark_and_light_presets_project_distinct_colors() {
    let classic = Theme::classic();
    for preset in [Preset::Dark, Preset::Light] {
        let mut settings = DesktopSettings::default();
        settings.theme.preset = preset;
        let shared = SharedTheme::from_desktop(&settings);
        let theme = Theme::from_desktop(&settings);
        assert_eq!(theme, Theme::from_shared(&shared));
        assert_mapping(&theme, &shared);
        assert_ne!(theme, classic, "{preset:?} differs from classic");
        assert_ne!(theme.sidebar_bg, classic.sidebar_bg, "{preset:?} sidebar differs");
        assert_ne!(theme.text, classic.text, "{preset:?} text differs");
        if preset == Preset::Dark {
            assert_ne!(theme.bg, classic.bg, "dark bg differs from classic");
        }
    }
    let mut dark = DesktopSettings::default();
    dark.theme.preset = Preset::Dark;
    let mut light = DesktopSettings::default();
    light.theme.preset = Preset::Light;
    assert_ne!(Theme::from_desktop(&dark).bg, Theme::from_desktop(&light).bg);
}

#[test]
fn custom_palette_roles_reach_every_installer_field() {
    let overrides = [
        (ColorRole::WindowBg, "#102030"),
        (ColorRole::TitleBg, "#203040"),
        (ColorRole::MenuBg, "#304050"),
        (ColorRole::MenuItemBg, "#405060"),
        (ColorRole::WindowFg, "#F0E0D0"),
        (ColorRole::TitleIdle, "#A0B0C0"),
        (ColorRole::FocusBorder, "#00AABB"),
        (ColorRole::IdleBorder, "#778899"),
        (ColorRole::SelectionBg, "#223344"),
        (ColorRole::MenuHover, "#118822"),
        (ColorRole::Sweep, "#CC3311"),
        (ColorRole::ScrollBg, "#556677"),
        (ColorRole::ScrollThumb, "#8899AA"),
    ];
    let mut raw = RawDesktopSettings::default();
    for (role, value) in overrides {
        raw.theme_colors.insert(role, value.to_owned());
    }
    let settings = validate(&raw).unwrap();
    let shared = SharedTheme::from_desktop(&settings);
    let theme = Theme::from_desktop(&settings);
    assert_mapping(&theme, &shared);
    assert_eq!(theme.bg, to_draw_color(Rgba::from_rgb24(0x102030)));
    assert_eq!(theme.sidebar_bg, to_draw_color(Rgba::from_rgb24(0x203040)));
    assert_eq!(theme.panel, to_draw_color(Rgba::from_rgb24(0x304050)));
    assert_eq!(theme.card, to_draw_color(Rgba::from_rgb24(0x405060)));
    assert_eq!(theme.text, to_draw_color(Rgba::from_rgb24(0xF0E0D0)));
    assert_eq!(theme.muted, to_draw_color(Rgba::from_rgb24(0xA0B0C0)));
    assert_eq!(theme.accent, to_draw_color(Rgba::from_rgb24(0x00AABB)));
    assert_eq!(theme.border, to_draw_color(Rgba::from_rgb24(0x778899)));
    assert_eq!(theme.selected_bg, to_draw_color(Rgba::from_rgb24(0x223344)));
    assert_eq!(theme.ok, to_draw_color(Rgba::from_rgb24(0x118822)));
    assert_eq!(theme.warn, to_draw_color(Rgba::from_rgb24(0xCC3311)));
    assert_eq!(theme.scrollbar_track, to_draw_color(Rgba::from_rgb24(0x556677)));
    assert_eq!(theme.scrollbar_thumb, to_draw_color(Rgba::from_rgb24(0x8899AA)));
}

#[test]
fn geometry_effects_and_extreme_values_map_and_clamp() {
    let mut raw = RawDesktopSettings::default();
    raw.theme_border_width = 2;
    raw.theme_menu_corner_radius = 9;
    raw.theme_menu_item_corner_radius = 5;
    raw.theme_menu_item_gap = 3;
    raw.theme_menu_item_inset = 4;
    raw.theme_menu_item_bevel_enable = true;
    raw.theme_menu_item_bevel_thickness = 2;
    raw.theme_window_bevel_enable = true;
    raw.theme_scrollbar_track_corner_radius = 6;
    raw.theme_scrollbar_thumb_corner_radius = 7;
    raw.shadow_enable = true;
    raw.shadow_offset_x = 6;
    raw.shadow_offset_y = -4;
    raw.shadow_radius = 10;
    raw.shadow_spread = 2;
    raw.shadow_color = "#112233".into();
    raw.shadow_opacity = 50;
    let settings = validate(&raw).unwrap();
    let shared = SharedTheme::from_desktop(&settings);
    let theme = Theme::from_desktop(&settings);
    assert_eq!(theme.panel_radius, 9.0);
    assert_eq!(theme.control_radius, 5.0);
    assert_eq!(theme.border_width, 2.0);
    assert_eq!(theme.item_gap, 3);
    assert_eq!(theme.item_inset, 4);
    assert_eq!(theme.scrollbar_track_radius, 6.0);
    assert_eq!(theme.scrollbar_thumb_radius, 7.0);
    assert!(theme.window_bevel);
    assert!(theme.item_bevel);
    assert_eq!(theme.item_bevel_thickness, 2);
    let shadow = theme.shadow.expect("drop shadow projected");
    assert_eq!(shadow.offset_x, 6);
    assert_eq!(shadow.offset_y, -4);
    assert_eq!(shadow.blur_radius, 10.0);
    assert_eq!(shadow.spread, 2);
    assert_eq!(shadow.color, to_draw_color(shared.shadow.as_ref().unwrap().color));

    // Extreme preview values clamp so inner controls remain usable.
    let mut raw = RawDesktopSettings::default();
    raw.theme_border_width = 16;
    raw.theme_menu_corner_radius = 64;
    raw.theme_menu_item_corner_radius = 32;
    raw.theme_menu_item_gap = 16;
    raw.theme_menu_item_inset = 16;
    raw.theme_menu_item_bevel_enable = true;
    raw.theme_menu_item_bevel_thickness = 8;
    raw.theme_scrollbar_track_corner_radius = 32;
    raw.theme_scrollbar_thumb_corner_radius = 32;
    let settings = validate(&raw).unwrap();
    let theme = Theme::from_desktop(&settings);
    assert_eq!(theme.panel_radius, MAX_PANEL_RADIUS);
    assert_eq!(theme.control_radius, MAX_CONTROL_RADIUS);
    assert_eq!(theme.border_width, MAX_INNER_BORDER_WIDTH as f32);
    assert_eq!(theme.item_gap, MAX_ITEM_GAP);
    assert_eq!(theme.item_inset, MAX_ITEM_INSET);
    assert_eq!(theme.scrollbar_track_radius, MAX_SCROLLBAR_RADIUS);
    assert_eq!(theme.scrollbar_thumb_radius, MAX_SCROLLBAR_RADIUS);
    assert_eq!(theme.item_bevel_thickness, MAX_BEVEL_THICKNESS as i32);
}

#[test]
fn default_classic_builtin_keeps_hack_dejavu_ttf_and_legacy_metrics() {
    let settings = DesktopSettings::default();
    let shared = SharedTheme::from_desktop(&settings);
    assert_eq!(shared, SharedTheme::classic());
    assert!(matches!(
        shared.font,
        FontSpec::Builtin {
            scale: 2,
            size: 0,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Normal,
            ..
        }
    ));
    let font = UiFont::from_font_spec(&shared.font);
    assert_eq!(
        font.paths(),
        &[DEFAULT_FONT_PATH.to_owned(), DEFAULT_FALLBACK_PATH.to_owned()],
        "builtin keeps Hack primary with DejaVu fallback"
    );
    assert!(font.antialias(), "builtin keeps antialias on for gen-0000");
    assert_eq!(font.font_scale(), 1.0, "baseline shell.font.scale=2 is 1.0x");
    assert_eq!(font.configured_px(), DEFAULT_NATIVE_PX);

    // The bitmap fallback grid (used when /lib/font is absent, as in host
    // tests) preserves the installer's historical 8x14 compact cells.
    let painter = TextPainter::with_font(
        GlyphAtlas::with_size(1, 2, 1024, 1024),
        Rc::new(UiFont::from_paths(&[], DEFAULT_NATIVE_PX, true)),
    );
    assert_eq!(painter.cell_width(1), CELL_W);
    assert_eq!(painter.cell_height(1), CELL_H);
}
