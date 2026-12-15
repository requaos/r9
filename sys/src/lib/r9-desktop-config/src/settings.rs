//! Option tree: raw values in, validated settings out (design §2).

use crate::binding::MouseBinding;
use crate::color::{ColorRole, Rgba};
use crate::error::DesktopError;
use std::collections::BTreeMap;

/// `input.scroll.linesPerStep` before validation (`types.either int str`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawScrollStep {
    Int(i64),
    Str(String),
}

/// Exactly the evaluated option values under `services.desktop`, excluding
/// the pre-existing flattened fields.  `Default` yields the design defaults.
/// Integers are signed: range checks happen before any unsigned conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawDesktopSettings {
    pub background_image: Option<String>,
    pub background_fit: String,
    pub background_color: Option<String>,
    pub theme_preset: String,
    /// Only non-null overrides; key = `ColorRole::key()`.
    pub theme_colors: BTreeMap<ColorRole, String>,
    pub theme_border_width: i64,
    pub shadow_enable: bool,
    pub shadow_offset_x: i64,
    pub shadow_offset_y: i64,
    pub shadow_radius: i64,
    pub shadow_spread: i64,
    pub shadow_color: String,
    pub shadow_opacity: i64,
    pub opacity_focused: i64,
    pub opacity_unfocused: i64,
    pub font_source: String,
    pub font_family: String,
    pub font_path: Option<String>,
    pub font_scale: i64,
    pub font_size: i64,
    pub font_line_spacing: i64,
    pub font_padding: i64,
    pub font_weight: String,
    pub font_antialias: bool,
    pub mouse_bindings: Vec<String>,
    pub chord_window_ms: i64,
    pub chord_slop_px: i64,
    pub scroll_lines_per_step: RawScrollStep,
    pub scroll_invert: bool,
    pub scroll_follows_pointer: bool,
}

impl Default for RawDesktopSettings {
    fn default() -> Self {
        Self {
            background_image: None,
            background_fit: "cover".into(),
            background_color: None,
            theme_preset: "plan9-classic".into(),
            theme_colors: BTreeMap::new(),
            theme_border_width: 4,
            shadow_enable: false,
            shadow_offset_x: 4,
            shadow_offset_y: 6,
            shadow_radius: 8,
            shadow_spread: 0,
            shadow_color: "#000000".into(),
            shadow_opacity: 35,
            opacity_focused: 100,
            opacity_unfocused: 100,
            font_source: "builtin".into(),
            font_family: "mono".into(),
            font_path: None,
            font_scale: 2,
            font_size: 0,
            font_line_spacing: 2,
            font_padding: 6,
            font_weight: "normal".into(),
            font_antialias: false,
            mouse_bindings: Vec::new(),
            chord_window_ms: 55,
            chord_slop_px: 4,
            scroll_lines_per_step: RawScrollStep::Int(1),
            scroll_invert: false,
            scroll_follows_pointer: true,
        }
    }
}

/// Raw spelling preserved; `resolved()` collapses aliases for runtime only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fit {
    Cover,
    Fill,
    Contain,
    Fit,
    Stretch,
    Center,
    Tile,
}

impl Fit {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "cover" => Fit::Cover,
            "fill" => Fit::Fill,
            "contain" => Fit::Contain,
            "fit" => Fit::Fit,
            "stretch" => Fit::Stretch,
            "center" => Fit::Center,
            "tile" => Fit::Tile,
            _ => return None,
        })
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Fit::Cover => "cover",
            Fit::Fill => "fill",
            Fit::Contain => "contain",
            Fit::Fit => "fit",
            Fit::Stretch => "stretch",
            Fit::Center => "center",
            Fit::Tile => "tile",
        }
    }
    /// `Fill → Cover`, `Fit → Contain`; result is one of the five modes.
    pub const fn resolved(self) -> Fit {
        match self {
            Fit::Fill => Fit::Cover,
            Fit::Fit => Fit::Contain,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Preset {
    Plan9Classic,
    Dark,
    Light,
}

impl Preset {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "plan9-classic" => Some(Preset::Plan9Classic),
            "dark" => Some(Preset::Dark),
            "light" => Some(Preset::Light),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Preset::Plan9Classic => "plan9-classic",
            Preset::Dark => "dark",
            Preset::Light => "light",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontSource {
    Builtin,
    Plan9,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontWeight {
    Normal,
    Bold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollStep {
    /// Positive, ≤ i64::MAX.
    Lines(u64),
    Page,
}

/// A validated colour with its original spelling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorValue {
    pub raw: String,
    pub rgba: Rgba,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Background {
    pub image: Option<String>,
    pub fit: Fit,
    pub color: Option<ColorValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub preset: Preset,
    pub colors: BTreeMap<ColorRole, ColorValue>,
    pub border_width: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropShadow {
    pub enable: bool,
    pub offset_x: i32,
    pub offset_y: i32,
    pub radius: u32,
    pub spread: u32,
    pub color: ColorValue,
    pub opacity: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effects {
    pub drop_shadow: DropShadow,
    pub opacity_focused: u8,
    pub opacity_unfocused: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellFont {
    pub source: FontSource,
    /// Always `"mono"` in v1.
    pub family: String,
    pub path: Option<String>,
    pub scale: u32,
    /// 0 = scaled native height.
    pub size: u32,
    pub line_spacing: u32,
    pub padding: u32,
    pub weight: FontWeight,
    pub antialias: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    pub font: ShellFont,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseInput {
    pub bindings: Vec<MouseBinding>,
    pub chord_window_ms: u32,
    pub chord_slop_px: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scroll {
    pub lines_per_step: ScrollStep,
    pub invert: bool,
    pub follows_pointer: bool,
}

/// Validated customization.  `Default` equals `validate(&Raw::default())`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopSettings {
    pub background: Background,
    pub theme: Theme,
    pub effects: Effects,
    pub shell: Shell,
    pub mouse: MouseInput,
    pub scroll: Scroll,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        validate(&RawDesktopSettings::default()).expect("defaults are valid")
    }
}

impl DesktopSettings {
    /// Back to raw option values (lossless; used by the emitter/codec tests).
    pub fn to_raw(&self) -> RawDesktopSettings {
        todo!("A1")
    }
}

/// First-failure validation in the order documented in `CONTRACT.md`.
pub fn validate(raw: &RawDesktopSettings) -> Result<DesktopSettings, DesktopError> {
    let _ = raw;
    todo!("A1")
}

impl ColorValue {
    pub fn parse(s: &str) -> Result<Self, crate::color::ColorError> {
        let _ = s;
        todo!("A1")
    }
}

pub fn validate_guest_path(p: &str) -> bool {
    let _ = p;
    todo!("A1")
}
