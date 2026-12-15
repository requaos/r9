//! Runtime resolution: presets, inheritance, aliases, binding masks.

use crate::binding::MouseBinding;
use crate::color::{ColorRole, Rgba};
use crate::settings::{DesktopSettings, Fit, FontWeight, Preset, ScrollStep};

/// Fully resolved palette, indexed by `ColorRole as usize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette(pub [Rgba; ColorRole::COUNT]);

impl Palette {
    /// Preset values from design §2 with `=` inheritance applied.
    pub fn preset(preset: Preset) -> Palette {
        let _ = preset;
        todo!("A1")
    }
    pub fn get(&self, role: ColorRole) -> Rgba {
        self.0[role as usize]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WallpaperSpec {
    pub path: String,
    /// One of Cover, Contain, Stretch, Center, Tile.
    pub fit: Fit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowSpec {
    pub offset_x: i32,
    pub offset_y: i32,
    pub radius: u32,
    pub spread: u32,
    /// Colour alpha already multiplied by `opacity` percent, rounded.
    pub color: Rgba,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontSpec {
    Builtin {
        scale: u32,
        size: u32,
        line_spacing: u32,
        padding: u32,
        weight: FontWeight,
        antialias: bool,
    },
    Plan9 {
        path: String,
        scale: u32,
        size: u32,
        line_spacing: u32,
        padding: u32,
        weight: FontWeight,
        antialias: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputSpec {
    pub bindings: Vec<MouseBinding>,
    pub chord_window_ms: u32,
    pub chord_slop_px: u32,
    pub lines_per_step: ScrollStep,
    pub invert: bool,
    pub follows_pointer: bool,
}

/// The immutable snapshot `rio` swaps in between frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDesktop {
    /// Desktop role already flattened to opaque (translucent override is
    /// composited over the preset desktop colour).
    pub palette: Palette,
    pub border_width: u32,
    /// `None` when disabled or the final alpha is zero.
    pub shadow: Option<ShadowSpec>,
    pub opacity_focused: u8,
    pub opacity_unfocused: u8,
    pub wallpaper: Option<WallpaperSpec>,
    pub font: FontSpec,
    pub input: InputSpec,
}

impl Default for ResolvedDesktop {
    fn default() -> Self {
        resolve(&DesktopSettings::default())
    }
}

/// Precedence: preset → non-null role → `background.color` (desktop only).
/// Null `windowBgUnfocused` follows resolved `windowBg`; null `cursor`
/// follows resolved `windowFg`.
pub fn resolve(settings: &DesktopSettings) -> ResolvedDesktop {
    let _ = settings;
    todo!("A1")
}
