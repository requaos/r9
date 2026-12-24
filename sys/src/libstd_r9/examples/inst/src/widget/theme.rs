#![forbid(unsafe_code)]

//! Installer widget palette and geometry derived from the shared
//! `r9-gpui` desktop [`Theme`](r9_gpui::theme::Theme).
//!
//! The mapping in [`Theme::from_shared`] is the single place installer scene
//! roles are defined; no scene code carries private palette constants.

use r9_draw::Color;
use r9_gpui::theme::{Theme as SharedTheme, to_draw_color};
use r9_nixcfg::r9_desktop_config::{ColorRole, DesktopSettings, Rgba, ShadowSpec};

/// How much `Sweep` is blended into `WindowBg` for error/status surfaces.
pub const DANGER_TINT_PERCENT: u32 = 22;
/// How much `MenuHover` is blended into `WindowBg` for success status tints.
pub const OK_TINT_PERCENT: u32 = 18;
/// How much `IdleBorder` is blended into `WindowBg` for input fields.
pub const INPUT_TINT_PERCENT: u32 = 14;
/// How much `IdleBorder` is blended into `WindowBg` for footer/preview strips.
pub const SURFACE_TINT_PERCENT: u32 = 7;
/// How much `MenuBg` is blended into `WindowBg` for the header surface.
pub const HEADER_TINT_PERCENT: u32 = 22;
/// How much `TitleBg` is blended into `WindowBg` for the positions editor.
pub const EDITOR_TINT_PERCENT: u32 = 65;
/// How much `TitleBg` is blended into `WindowBg` for the editor canvas.
pub const EDITOR_CANVAS_TINT_PERCENT: u32 = 100;
/// How much `TitleBg` is blended into `MenuBg` for unfocused editor windows.
pub const EDITOR_WINDOW_TINT_PERCENT: u32 = 45;
/// Modal backdrop alpha.
pub const OVERLAY_ALPHA: u8 = 0x99;

/// Inner-control geometry clamps: extreme preview values stay usable.
pub const MAX_PANEL_RADIUS: f32 = 24.0;
pub const MAX_CONTROL_RADIUS: f32 = 16.0;
pub const MAX_SCROLLBAR_RADIUS: f32 = 16.0;
pub const MAX_INNER_BORDER_WIDTH: u32 = 6;
pub const MAX_ITEM_GAP: i32 = 12;
pub const MAX_ITEM_INSET: i32 = 12;
pub const MAX_BEVEL_THICKNESS: u32 = 4;

/// Drop shadow projected from `effects.dropShadow` for scene panels.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct InstShadow {
    pub offset_x: i32,
    pub offset_y: i32,
    pub blur_radius: f32,
    pub spread: i32,
    pub color: Color,
}

/// Installer scene theme projected from the shared desktop theme.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Theme {
    /// `WindowBg`
    pub bg: Color,
    /// `TitleBg`
    pub sidebar_bg: Color,
    /// `MenuBg`
    pub panel: Color,
    /// `MenuItemBg`
    pub card: Color,
    /// `WindowFg`
    pub text: Color,
    /// `TitleIdle`
    pub muted: Color,
    /// `FocusBorder`
    pub accent: Color,
    /// `IdleBorder`
    pub border: Color,
    /// `MenuHover`
    pub ok: Color,
    /// `Sweep`
    pub warn: Color,
    /// `Sweep` tinted over `WindowBg`.
    pub danger_bg: Color,
    /// `MenuHover` tinted over `WindowBg`.
    pub status_ok_bg: Color,
    /// `IdleBorder` tinted over `WindowBg`.
    pub input_bg: Color,
    /// Subtle `IdleBorder` tint over `WindowBg` (footer/preview strips).
    pub surface_bg: Color,
    /// Subtle `MenuBg` tint over `WindowBg` (header surface).
    pub header_bg: Color,
    /// Positions editor panel surface.
    pub editor_bg: Color,
    /// Positions editor canvas surface.
    pub editor_canvas_bg: Color,
    /// Unfocused positions editor window surface.
    pub editor_window_bg: Color,
    /// Text over `editor_window_bg`.
    pub editor_window_fg: Color,
    /// `SelectionBg`
    pub focus_bg: Color,
    /// `SelectionBg`
    pub selected_bg: Color,
    /// Modal backdrop derived from `TitleBg` with [`OVERLAY_ALPHA`].
    pub overlay: Color,
    /// `ScrollBg`
    pub scrollbar_track: Color,
    /// `ScrollThumb`
    pub scrollbar_thumb: Color,
    /// Readable text over `accent`.
    pub on_accent: Color,
    /// Readable text over `warn`.
    pub on_warn: Color,
    /// Readable text over `ok`.
    pub on_ok: Color,
    /// Readable text over `selected_bg`/`focus_bg`.
    pub on_selection: Color,
    /// `theme.menu.cornerRadius`, clamped for inner panels.
    pub panel_radius: f32,
    /// `theme.menu.itemCornerRadius`, clamped for inner controls.
    pub control_radius: f32,
    /// `theme.borderWidth`, clamped for inner controls.
    pub border_width: f32,
    /// `theme.menu.itemGap`, clamped.
    pub item_gap: i32,
    /// `theme.menu.itemInset`, clamped.
    pub item_inset: i32,
    /// `theme.scrollbar.trackCornerRadius`, clamped.
    pub scrollbar_track_radius: f32,
    /// `theme.scrollbar.thumbCornerRadius`, clamped.
    pub scrollbar_thumb_radius: f32,
    /// `theme.window.bevel.enable`
    pub window_bevel: bool,
    /// `theme.menu.itemBevel.enable`
    pub item_bevel: bool,
    /// `theme.menu.itemBevel.thickness`, clamped.
    pub item_bevel_thickness: i32,
    /// `effects.dropShadow`, when enabled.
    pub shadow: Option<InstShadow>,
}

impl Theme {
    /// Map the shared desktop theme onto the installer roles.
    pub fn from_shared(theme: &SharedTheme) -> Self {
        let role = |role| theme.rgba(role);
        let window_bg = role(ColorRole::WindowBg);
        let title_bg = role(ColorRole::TitleBg);
        let menu_bg = role(ColorRole::MenuBg);
        let idle_border = role(ColorRole::IdleBorder);
        let selection_bg = role(ColorRole::SelectionBg);
        let accent = role(ColorRole::FocusBorder);
        let warn = role(ColorRole::Sweep);
        let ok = role(ColorRole::MenuHover);
        let editor_window_bg = mix_rgba(menu_bg, title_bg, EDITOR_WINDOW_TINT_PERCENT);
        let overlay = Rgba { a: OVERLAY_ALPHA, ..title_bg };
        let shadow = theme.shadow.as_ref().map(shadow_from_spec);
        Self {
            bg: to_draw_color(window_bg),
            sidebar_bg: to_draw_color(title_bg),
            panel: to_draw_color(menu_bg),
            card: to_draw_color(role(ColorRole::MenuItemBg)),
            text: to_draw_color(role(ColorRole::WindowFg)),
            muted: to_draw_color(role(ColorRole::TitleIdle)),
            accent: to_draw_color(accent),
            border: to_draw_color(idle_border),
            ok: to_draw_color(ok),
            warn: to_draw_color(warn),
            danger_bg: to_draw_color(mix_rgba(window_bg, warn, DANGER_TINT_PERCENT)),
            status_ok_bg: to_draw_color(mix_rgba(window_bg, ok, OK_TINT_PERCENT)),
            input_bg: to_draw_color(mix_rgba(window_bg, idle_border, INPUT_TINT_PERCENT)),
            surface_bg: to_draw_color(mix_rgba(window_bg, idle_border, SURFACE_TINT_PERCENT)),
            header_bg: to_draw_color(mix_rgba(window_bg, menu_bg, HEADER_TINT_PERCENT)),
            editor_bg: to_draw_color(mix_rgba(window_bg, title_bg, EDITOR_TINT_PERCENT)),
            editor_canvas_bg: to_draw_color(mix_rgba(
                window_bg,
                title_bg,
                EDITOR_CANVAS_TINT_PERCENT,
            )),
            editor_window_bg: to_draw_color(editor_window_bg),
            editor_window_fg: to_draw_color(theme.contrast_text(editor_window_bg)),
            focus_bg: to_draw_color(selection_bg),
            selected_bg: to_draw_color(selection_bg),
            overlay: to_draw_color(overlay),
            scrollbar_track: to_draw_color(role(ColorRole::ScrollBg)),
            scrollbar_thumb: to_draw_color(role(ColorRole::ScrollThumb)),
            on_accent: to_draw_color(theme.contrast_text(accent)),
            on_warn: to_draw_color(theme.contrast_text(warn)),
            on_ok: to_draw_color(theme.contrast_text(ok)),
            on_selection: to_draw_color(theme.contrast_text(selection_bg)),
            panel_radius: (theme.menu_corner_radius as f32).min(MAX_PANEL_RADIUS),
            control_radius: (theme.menu_item_corner_radius as f32).min(MAX_CONTROL_RADIUS),
            border_width: theme.border_width.min(MAX_INNER_BORDER_WIDTH) as f32,
            item_gap: (theme.menu_item_gap as i32).min(MAX_ITEM_GAP),
            item_inset: (theme.menu_item_inset as i32).min(MAX_ITEM_INSET),
            scrollbar_track_radius: (theme.scrollbar_track_corner_radius as f32)
                .min(MAX_SCROLLBAR_RADIUS),
            scrollbar_thumb_radius: (theme.scrollbar_thumb_corner_radius as f32)
                .min(MAX_SCROLLBAR_RADIUS),
            window_bevel: theme.window_bevel,
            item_bevel: theme.menu_item_bevel,
            item_bevel_thickness: theme
                .menu_item_bevel_thickness
                .clamp(1, MAX_BEVEL_THICKNESS) as i32,
            shadow,
        }
    }

    /// Project the installer theme from current desktop settings.
    pub fn from_desktop(settings: &DesktopSettings) -> Self {
        Self::from_shared(&SharedTheme::from_desktop(settings))
    }

    /// Classic palette and default geometry.
    pub fn classic() -> Self {
        Self::from_shared(&SharedTheme::classic())
    }

    /// 35% toward white, matching the shared bevel helper.
    pub fn bevel_highlight(color: Color) -> Color {
        to_draw_color(SharedTheme::bevel_highlight(color_rgba(color)))
    }

    /// 35% toward black, matching the shared bevel helper.
    pub fn bevel_shadow(color: Color) -> Color {
        to_draw_color(SharedTheme::bevel_shadow(color_rgba(color)))
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::classic()
    }
}

fn shadow_from_spec(spec: &ShadowSpec) -> InstShadow {
    InstShadow {
        offset_x: spec.offset_x,
        offset_y: spec.offset_y,
        blur_radius: spec.radius as f32,
        spread: spec.spread as i32,
        color: to_draw_color(spec.color),
    }
}

fn color_rgba(color: Color) -> Rgba {
    Rgba { r: color.r(), g: color.g(), b: color.b(), a: color.a() }
}

/// Linear blend of `tint` over `base` by `percent` (0..=100), rounded half up.
pub fn mix_rgba(base: Rgba, tint: Rgba, percent: u32) -> Rgba {
    let p = percent.min(100);
    let mix = |b: u8, t: u8| ((b as u32 * (100 - p) + t as u32 * p + 50) / 100) as u8;
    Rgba { r: mix(base.r, tint.r), g: mix(base.g, tint.g), b: mix(base.b, tint.b), a: 0xFF }
}
