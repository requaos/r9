//! Resolved theme roles: classic parity with the native `COL_*` palette,
//! per-role wiring from a custom palette, and wire byte orders.

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{
    ColorRole, FontSpec, FontWeight, InputSpec, Palette, ResolvedDesktop, Rgba, ScrollStep,
};
use r9_draw::color::Color;
use rio::theme::{Theme, paint_bgra, to_draw_color, to_pixel, upload_rgba};

fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba::rgb(r, g, b)
}

fn resolved(palette: Palette, border_width: u32) -> ResolvedDesktop {
    ResolvedDesktop {
        palette,
        border_width,
        window_corner_radius: 0,
        window_bevel: false,
        menu_corner_radius: 0,
        menu_item_corner_radius: 0,
        menu_item_gap: 0,
        menu_item_inset: 0,
        menu_item_bevel: false,
        menu_item_bevel_thickness: 1,
        scrollbar_track_corner_radius: 0,
        scrollbar_thumb_corner_radius: 0,
        shadow: None,
        opacity_focused: 100,
        opacity_unfocused: 100,
        wallpaper: None,
        font: FontSpec::Builtin {
            scale: 2,
            size: 0,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Normal,
            antialias: false,
        },
        true_color: true,
        input: InputSpec {
            bindings: Vec::new(),
            chord_window_ms: 0,
            chord_slop_px: 0,
            lines_per_step: ScrollStep::Lines(3),
            invert: false,
            follows_pointer: false,
            wheel_enable: true,
        },
    }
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

/// The `COL_*` values in `desktop.rs` today, by literal.
const NATIVE: &[(&str, Rgba)] = &[
    ("COL_DESKTOP", Rgba::rgb(119, 119, 119)),
    ("COL_FOCUS_BORDER", Rgba::rgb(85, 170, 170)),
    ("COL_IDLE_BORDER", Rgba::rgb(158, 238, 238)),
    ("COL_WIN_BG", Rgba::rgb(255, 255, 255)),
    ("COL_WIN_FG", Rgba::rgb(0, 0, 0)),
    ("COL_SCROLL_BG", Rgba::rgb(204, 204, 204)),
    ("COL_SCROLL_THUMB", Rgba::rgb(119, 119, 119)),
    ("COL_SCROLL_RULE", Rgba::rgb(136, 136, 136)),
    ("COL_MENU_BG", Rgba::rgb(234, 255, 234)),
    ("COL_MENU_BORDER", Rgba::rgb(68, 136, 68)),
    ("COL_MENU_HOVER", Rgba::rgb(68, 136, 68)),
    ("COL_MENU_TEXT", Rgba::rgb(0, 0, 0)),
    ("COL_SWEEP", Rgba::rgb(220, 48, 48)),
];

fn classic_role_for(name: &str, t: &Theme) -> Rgba {
    match name {
        "COL_DESKTOP" => t.desktop,
        "COL_FOCUS_BORDER" => t.focus_border,
        "COL_IDLE_BORDER" => t.idle_border,
        "COL_WIN_BG" => t.window_bg,
        "COL_WIN_FG" => t.window_fg,
        "COL_SCROLL_BG" => t.scroll_bg,
        "COL_SCROLL_THUMB" => t.scroll_thumb,
        "COL_SCROLL_RULE" => t.scroll_rule,
        "COL_MENU_BG" => t.menu_bg,
        "COL_MENU_BORDER" => t.menu_border,
        "COL_MENU_HOVER" => t.menu_hover,
        "COL_MENU_TEXT" => t.menu_text,
        "COL_SWEEP" => t.sweep,
        other => panic!("unmapped native constant {other}"),
    }
}

#[test]
fn classic_equals_every_native_col_constant() {
    let t = Theme::classic();
    for &(name, want) in NATIVE {
        assert_eq!(classic_role_for(name, &t), want, "{name}");
    }
}

/// Parse `const COL_X: Rgba = Rgba::new(r, g, b)` / `Rgba::WHITE` / `Rgba::BLACK`.
fn parse_native_constants(src: &str) -> Vec<(String, Rgba)> {
    let mut out = Vec::new();
    for line in src.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("const COL_") else { continue };
        let (name, value) = rest.split_once(": Rgba = ").expect("COL_ constant shape");
        let value = value.trim_end_matches(';');
        let rgba = match value {
            "Rgba::WHITE" => rgb(255, 255, 255),
            "Rgba::BLACK" => rgb(0, 0, 0),
            v => {
                let args = v.strip_prefix("Rgba::new(").and_then(|v| v.strip_suffix(')'));
                let n: Vec<u8> = args
                    .expect("Rgba::new literal")
                    .split(',')
                    .map(|p| p.trim().parse().expect("u8 channel"))
                    .collect();
                rgb(n[0], n[1], n[2])
            }
        };
        out.push((format!("COL_{name}"), rgba));
    }
    out
}

#[test]
fn classic_matches_constants_parsed_from_desktop_source() {
    let t = Theme::classic();
    for (name, want) in parse_native_constants(include_str!("../src/desktop.rs")) {
        assert_eq!(classic_role_for(&name, &t), want, "{name} drifted from Theme::classic");
    }
}

#[test]
fn classic_covers_native_literals_outside_col_constants() {
    let t = Theme::classic();
    // Menu hover text is a literal `Rgba::WHITE` and the caret reuses COL_WIN_FG.
    assert_eq!(t.menu_hover_text, rgb(255, 255, 255));
    assert_eq!(t.caret, t.window_fg);
    // Cursor arrow bytes: '1' fill [255,255,255,255], '2' outline [0,0,0,255].
    assert_eq!(upload_rgba(t.pointer_fill), [255, 255, 255, 255]);
    assert_eq!(upload_rgba(t.pointer_outline), [0, 0, 0, 255]);
    assert_eq!(t.window_bg_unfocused, t.window_bg);
    assert_eq!(t.border_width, 4);
}

#[test]
fn classic_extended_roles_follow_plan_table() {
    let t = Theme::classic();
    let want = [
        (t.selection_bg, 0x9EEEEE),
        (t.selection_fg, 0x000000),
        (t.title_bg, 0xD6D6D6),
        (t.title_focused, 0x0F766E),
        (t.title_idle, 0x64748B),
        (t.gpu_placeholder, 0x2A2A2A),
        (t.vdbar_bg, 0x1F2938),
        (t.vdbar_active, 0x2E7D32),
        (t.vdbar_tab, 0x3B4A5F),
        (t.vdbar_text, 0xFFFFFF),
        (t.vdbar_badge, 0x0B1220),
    ];
    for (i, (got, rgb24)) in want.into_iter().enumerate() {
        assert_eq!(got, Rgba::from_rgb24(rgb24), "row {i}");
    }
}

#[test]
fn classic_palette_round_trips_through_from_resolved() {
    let palette = Theme::classic_palette();
    let t = Theme::from_resolved(&resolved(palette, 4));
    assert_eq!(t, Theme::classic());
}

#[test]
fn every_role_reaches_its_field_from_a_custom_palette() {
    let p = distinct_palette();
    let t = Theme::from_resolved(&resolved(p.clone(), 9));
    let g = |r| p.get(r);
    assert_eq!(t.desktop, g(ColorRole::Desktop));
    assert_eq!(t.window_bg, g(ColorRole::WindowBg));
    assert_eq!(t.window_bg_unfocused, g(ColorRole::WindowBgUnfocused));
    assert_eq!(t.window_fg, g(ColorRole::WindowFg));
    assert_eq!(t.caret, g(ColorRole::Cursor));
    assert_eq!(t.focus_border, g(ColorRole::FocusBorder));
    assert_eq!(t.idle_border, g(ColorRole::IdleBorder));
    assert_eq!(t.scroll_bg, g(ColorRole::ScrollBg));
    assert_eq!(t.scroll_thumb, g(ColorRole::ScrollThumb));
    assert_eq!(t.scroll_rule, g(ColorRole::ScrollRule));
    assert_eq!(t.menu_bg, g(ColorRole::MenuBg));
    assert_eq!(t.menu_item_bg, g(ColorRole::MenuItemBg));
    assert_eq!(t.menu_border, g(ColorRole::MenuBorder));
    assert_eq!(t.menu_hover, g(ColorRole::MenuHover));
    assert_eq!(t.menu_text, g(ColorRole::MenuText));
    assert_eq!(t.menu_hover_text, g(ColorRole::MenuHoverText));
    assert_eq!(t.sweep, g(ColorRole::Sweep));
    assert_eq!(t.selection_bg, g(ColorRole::SelectionBg));
    assert_eq!(t.selection_fg, g(ColorRole::SelectionFg));
    assert_eq!(t.pointer_fill, g(ColorRole::PointerFill));
    assert_eq!(t.pointer_outline, g(ColorRole::PointerOutline));
    assert_eq!(t.title_bg, g(ColorRole::TitleBg));
    assert_eq!(t.title_focused, g(ColorRole::TitleFocused));
    assert_eq!(t.title_idle, g(ColorRole::TitleIdle));
    assert_eq!(t.gpu_placeholder, g(ColorRole::GpuPlaceholder));
    assert_eq!(t.vdbar_bg, g(ColorRole::VdbarBg));
    assert_eq!(t.vdbar_active, g(ColorRole::VdbarActive));
    assert_eq!(t.vdbar_tab, g(ColorRole::VdbarTab));
    assert_eq!(t.vdbar_text, g(ColorRole::VdbarText));
    assert_eq!(t.vdbar_badge, g(ColorRole::VdbarBadge));
    assert_eq!(t.border_width, 9);
    for &role in ColorRole::ALL {
        assert_eq!(t.get(role), p.get(role), "{}", role.key());
    }
    assert_eq!(t.palette(), p);
}

#[test]
fn pointer_is_distinct_from_caret() {
    let t = Theme::from_resolved(&resolved(distinct_palette(), 4));
    assert_ne!(t.pointer_fill, t.caret);
    assert_ne!(t.pointer_outline, t.caret);
}

#[test]
fn focus_selectors_pick_the_right_role() {
    let t = Theme::from_resolved(&resolved(distinct_palette(), 4));
    assert_eq!(t.border(true), t.focus_border);
    assert_eq!(t.border(false), t.idle_border);
    assert_eq!(t.window_background(true), t.window_bg);
    assert_eq!(t.window_background(false), t.window_bg_unfocused);
    assert_eq!(t.title_label(true), t.title_focused);
    assert_eq!(t.title_label(false), t.title_idle);
}

#[test]
fn draw_color_packs_rrggbbaa() {
    let c = Rgba { r: 0x11, g: 0x22, b: 0x33, a: 0x44 };
    assert_eq!(to_draw_color(c), Color(0x1122_3344));
    assert_eq!(to_draw_color(rgb(255, 0, 0)), Color::RED);
    assert_eq!(to_draw_color(rgb(255, 255, 255)), Color::WHITE);
    assert_eq!(to_draw_color(rgb(0, 0, 0)), Color::BLACK);
}

#[test]
fn upload_bytes_are_rgba_and_paint_bytes_are_bgra() {
    let c = Rgba { r: 0x11, g: 0x22, b: 0x33, a: 0x44 };
    assert_eq!(upload_rgba(c), [0x11, 0x22, 0x33, 0x44]);
    assert_eq!(paint_bgra(c), [0x33, 0x22, 0x11, 0x44]);
    let red = rgb(255, 0, 0);
    assert_eq!(upload_rgba(red), [255, 0, 0, 255]);
    assert_eq!(paint_bgra(red), [0, 0, 255, 255]);
}

#[test]
fn packing_agrees_with_the_real_raster_wire_paths() {
    let c = Rgba { r: 0xDC, g: 0x30, b: 0x10, a: 0x80 };
    let img = Image::filled(1, 1, to_pixel(c));
    assert_eq!(img.wire_rgba(), upload_rgba(c).to_vec());
    assert_eq!(img.wire_bgra(), paint_bgra(c).to_vec());
    let p: Px = to_pixel(c);
    assert_eq!((p.r, p.g, p.b, p.a), (c.r, c.g, c.b, c.a));
}
