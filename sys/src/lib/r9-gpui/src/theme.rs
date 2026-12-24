//! Shared desktop theme derived from `r9-desktop-config`, plus the live
//! watcher any `r9-gpui` application can poll.
//!
//! The type carries every palette role, geometry/bevel/radius option, effect,
//! wallpaper, font selection and input configuration so `inst`, `acme`,
//! `chat-rs` and `rio` share one role mapping and one reload path.

#![forbid(unsafe_code)]

use r9_desktop_config::{
    ColorRole, DesktopSettings, FontSpec, InputSpec, Palette, ResolvedDesktop, Rgba, ShadowSpec,
    WallpaperSpec, load_active_resolved, resolve,
};
use r9_draw::Color;

pub mod watch;
pub use watch::{DEFAULT_POLL_INTERVAL, ThemeWatcher, ThemeWatcherHandle};

/// The classic native border width (`window::BORDER_PX`).
pub const CLASSIC_BORDER_WIDTH: u32 = 4;

/// Resolved appearance shared by every `r9-gpui` consumer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    /// All 30 palette roles, indexed by `ColorRole as usize`.
    pub palette: Palette,
    pub border_width: u32,
    pub window_corner_radius: u32,
    pub window_bevel: bool,
    pub menu_corner_radius: u32,
    pub menu_item_corner_radius: u32,
    pub menu_item_gap: u32,
    pub menu_item_inset: u32,
    pub menu_item_bevel: bool,
    pub menu_item_bevel_thickness: u32,
    pub scrollbar_track_corner_radius: u32,
    pub scrollbar_thumb_corner_radius: u32,
    pub shadow: Option<ShadowSpec>,
    pub opacity_focused: u8,
    pub opacity_unfocused: u8,
    pub wallpaper: Option<WallpaperSpec>,
    pub font: FontSpec,
    pub true_color: bool,
    pub input: InputSpec,
}

impl Theme {
    pub fn from_resolved(resolved: &ResolvedDesktop) -> Self {
        Self {
            palette: resolved.palette.clone(),
            border_width: resolved.border_width,
            window_corner_radius: resolved.window_corner_radius,
            window_bevel: resolved.window_bevel,
            menu_corner_radius: resolved.menu_corner_radius,
            menu_item_corner_radius: resolved.menu_item_corner_radius,
            menu_item_gap: resolved.menu_item_gap,
            menu_item_inset: resolved.menu_item_inset,
            menu_item_bevel: resolved.menu_item_bevel,
            menu_item_bevel_thickness: resolved.menu_item_bevel_thickness,
            scrollbar_track_corner_radius: resolved.scrollbar_track_corner_radius,
            scrollbar_thumb_corner_radius: resolved.scrollbar_thumb_corner_radius,
            shadow: resolved.shadow.clone(),
            opacity_focused: resolved.opacity_focused,
            opacity_unfocused: resolved.opacity_unfocused,
            wallpaper: resolved.wallpaper.clone(),
            font: resolved.font.clone(),
            true_color: resolved.true_color,
            input: resolved.input.clone(),
        }
    }

    /// Resolve validated settings into the shared theme.
    pub fn from_desktop(settings: &DesktopSettings) -> Self {
        Self::from_resolved(&resolve(settings))
    }

    /// Load the active configuration (`R9_RIO_CONFIG` or `/cfg/r9/current`).
    pub fn load_active() -> Self {
        Self::from_resolved(&load_active_resolved())
    }

    /// The `plan9-classic` palette, independent of `Palette::preset`.
    pub fn classic_palette() -> Palette {
        Palette::preset(r9_desktop_config::Preset::Plan9Classic)
    }

    /// Pixel-for-pixel today's native desktop: classic palette and border 4.
    pub fn classic() -> Self {
        let mut resolved = resolve(&DesktopSettings::default());
        resolved.palette = Self::classic_palette();
        resolved.border_width = CLASSIC_BORDER_WIDTH;
        Self::from_resolved(&resolved)
    }

    /// Straight-alpha RGBA for a palette role.
    pub fn rgba(&self, role: ColorRole) -> Rgba {
        self.palette.get(role)
    }

    /// Packed `0xRRGGBBAA` for `r9_draw` fills and GPUI quads.
    pub fn color(&self, role: ColorRole) -> Color {
        to_draw_color(self.rgba(role))
    }

    pub fn border(&self, focused: bool) -> Rgba {
        self.rgba(if focused { ColorRole::FocusBorder } else { ColorRole::IdleBorder })
    }

    pub fn window_background(&self, focused: bool) -> Rgba {
        self.rgba(if focused { ColorRole::WindowBg } else { ColorRole::WindowBgUnfocused })
    }

    /// The titlebar label bar colour.
    pub fn title_label(&self, focused: bool) -> Rgba {
        self.rgba(if focused { ColorRole::TitleFocused } else { ColorRole::TitleIdle })
    }

    /// Pick a readable foreground (black or white) for `background` using
    /// WCAG relative-luminance contrast.
    pub fn contrast_text(&self, background: Rgba) -> Rgba {
        let luminance = relative_luminance(background);
        let against_black = (luminance + 0.05) / 0.05;
        let against_white = 1.05 / (luminance + 0.05);
        if against_black >= against_white { Rgba::rgb(0, 0, 0) } else { Rgba::rgb(255, 255, 255) }
    }

    /// 35% toward white, rounded half up, alpha preserved.
    pub const fn bevel_highlight(c: Rgba) -> Rgba {
        bevel_highlight(c)
    }

    /// 35% toward black, rounded half up, alpha preserved.
    pub const fn bevel_shadow(c: Rgba) -> Rgba {
        bevel_shadow(c)
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::classic()
    }
}

/// Packed `0xRRGGBBAA` for `r9_draw` fills and GPUI quads.
pub const fn to_draw_color(c: Rgba) -> Color {
    Color(c.to_rrggbbaa())
}

/// Straight R,G,B,A bytes, the raster `upload_rect` and `Image::load_rgba` take.
pub const fn upload_rgba(c: Rgba) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

fn linear_channel(v: u8) -> f64 {
    let s = v as f64 / 255.0;
    if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

fn relative_luminance(c: Rgba) -> f64 {
    0.2126 * linear_channel(c.r) + 0.7152 * linear_channel(c.g) + 0.0722 * linear_channel(c.b)
}

const fn mix_highlight(v: u8) -> u8 {
    ((v as u32 * 65 + 255 * 35 + 50) / 100) as u8
}

const fn mix_shadow(v: u8) -> u8 {
    ((v as u32 * 65 + 50) / 100) as u8
}

/// 35% toward white, rounded half up, alpha preserved.
pub const fn bevel_highlight(c: Rgba) -> Rgba {
    Rgba { r: mix_highlight(c.r), g: mix_highlight(c.g), b: mix_highlight(c.b), a: c.a }
}

/// 35% toward black, rounded half up, alpha preserved.
pub const fn bevel_shadow(c: Rgba) -> Rgba {
    Rgba { r: mix_shadow(c.r), g: mix_shadow(c.g), b: mix_shadow(c.b), a: c.a }
}
