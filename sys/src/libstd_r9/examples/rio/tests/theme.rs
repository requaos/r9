//! Resolved theme roles: classic parity with the native `COL_*` palette,
//! per-role wiring from a custom palette, and wire byte orders.

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{ColorRole, Palette, ResolvedDesktop, Rgba};
use r9_draw::color::Color;
use r9_gpui::theme::{Theme, to_draw_color, upload_rgba};
use rio::theme::{paint_bgra, to_pixel};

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
    let role = match name {
        "COL_DESKTOP" => ColorRole::Desktop,
        "COL_FOCUS_BORDER" => ColorRole::FocusBorder,
        "COL_IDLE_BORDER" => ColorRole::IdleBorder,
        "COL_WIN_BG" => ColorRole::WindowBg,
        "COL_WIN_FG" => ColorRole::WindowFg,
        "COL_SCROLL_BG" => ColorRole::ScrollBg,
        "COL_SCROLL_THUMB" => ColorRole::ScrollThumb,
        "COL_SCROLL_RULE" => ColorRole::ScrollRule,
        "COL_MENU_BG" => ColorRole::MenuBg,
        "COL_MENU_BORDER" => ColorRole::MenuBorder,
        "COL_MENU_HOVER" => ColorRole::MenuHover,
        "COL_MENU_TEXT" => ColorRole::MenuText,
        "COL_SWEEP" => ColorRole::Sweep,
        other => panic!("unmapped native constant {other}"),
    };
    t.rgba(role)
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
    assert_eq!(t.rgba(ColorRole::MenuHoverText), rgb(255, 255, 255));
    assert_eq!(t.rgba(ColorRole::Cursor), t.rgba(ColorRole::WindowFg));
    // Cursor arrow bytes: '1' fill [255,255,255,255], '2' outline [0,0,0,255].
    assert_eq!(upload_rgba(t.rgba(ColorRole::PointerFill)), [255, 255, 255, 255]);
    assert_eq!(upload_rgba(t.rgba(ColorRole::PointerOutline)), [0, 0, 0, 255]);
    assert_eq!(t.rgba(ColorRole::WindowBgUnfocused), t.rgba(ColorRole::WindowBg));
    assert_eq!(t.border_width, 4);
}

#[test]
fn classic_extended_roles_follow_plan_table() {
    let t = Theme::classic();
    let want = [
        (t.rgba(ColorRole::SelectionBg), 0x9EEEEE),
        (t.rgba(ColorRole::SelectionFg), 0x000000),
        (t.rgba(ColorRole::TitleBg), 0xD6D6D6),
        (t.rgba(ColorRole::TitleFocused), 0x0F766E),
        (t.rgba(ColorRole::TitleIdle), 0x64748B),
        (t.rgba(ColorRole::GpuPlaceholder), 0x2A2A2A),
        (t.rgba(ColorRole::VdbarBg), 0x1F2938),
        (t.rgba(ColorRole::VdbarActive), 0x2E7D32),
        (t.rgba(ColorRole::VdbarTab), 0x3B4A5F),
        (t.rgba(ColorRole::VdbarText), 0xFFFFFF),
        (t.rgba(ColorRole::VdbarBadge), 0x0B1220),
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
fn classic_geometry_matches_existing_rio_defaults() {
    let t = Theme::classic();
    assert_eq!(t.border_width, 4);
    assert_eq!(t.window_corner_radius, 0);
    assert!(!t.window_bevel);
    assert_eq!(t.menu_corner_radius, 0);
    assert_eq!(t.menu_item_corner_radius, 0);
    assert_eq!(t.menu_item_gap, 0);
    assert_eq!(t.menu_item_inset, 0);
    assert!(!t.menu_item_bevel);
    assert_eq!(t.menu_item_bevel_thickness, 1);
    assert_eq!(t.scrollbar_track_corner_radius, 0);
    assert_eq!(t.scrollbar_thumb_corner_radius, 0);
    assert_eq!(t, Theme::default());
}

#[test]
fn custom_geometry_reaches_shared_theme_fields() {
    let mut r = resolved(distinct_palette(), 7);
    r.window_corner_radius = 12;
    r.window_bevel = true;
    r.menu_corner_radius = 9;
    r.menu_item_corner_radius = 5;
    r.menu_item_gap = 3;
    r.menu_item_inset = 4;
    r.menu_item_bevel = true;
    r.menu_item_bevel_thickness = 2;
    r.scrollbar_track_corner_radius = 6;
    r.scrollbar_thumb_corner_radius = 8;
    let t = Theme::from_resolved(&r);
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
    assert_eq!(t.scrollbar_thumb_corner_radius, 8);
}

#[test]
fn pointer_is_distinct_from_caret() {
    let t = Theme::from_resolved(&resolved(distinct_palette(), 4));
    assert_ne!(t.rgba(ColorRole::PointerFill), t.rgba(ColorRole::Cursor));
    assert_ne!(t.rgba(ColorRole::PointerOutline), t.rgba(ColorRole::Cursor));
}

#[test]
fn focus_selectors_pick_the_right_role() {
    let t = Theme::from_resolved(&resolved(distinct_palette(), 4));
    assert_eq!(t.border(true), t.rgba(ColorRole::FocusBorder));
    assert_eq!(t.border(false), t.rgba(ColorRole::IdleBorder));
    assert_eq!(t.window_background(true), t.rgba(ColorRole::WindowBg));
    assert_eq!(t.window_background(false), t.rgba(ColorRole::WindowBgUnfocused));
    assert_eq!(t.title_label(true), t.rgba(ColorRole::TitleFocused));
    assert_eq!(t.title_label(false), t.rgba(ColorRole::TitleIdle));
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
