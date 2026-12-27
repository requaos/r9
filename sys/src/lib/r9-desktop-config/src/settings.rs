//! Option tree: raw values in, validated settings out (design §2).

use crate::binding::MouseBinding;
use crate::color::{ColorRole, Rgba};
use crate::error::{DesktopError, ErrorCode};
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
    pub theme_window_corner_radius: i64,
    pub theme_window_bevel_enable: bool,
    pub theme_menu_corner_radius: i64,
    pub theme_menu_item_corner_radius: i64,
    pub theme_menu_item_gap: i64,
    pub theme_menu_item_inset: i64,
    pub theme_menu_item_bevel_enable: bool,
    pub theme_menu_item_bevel_thickness: i64,
    pub theme_scrollbar_track_corner_radius: i64,
    pub theme_scrollbar_thumb_corner_radius: i64,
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
    #[cfg(feature = "shell-ext")]
    pub font_fallback_paths: Vec<String>,
    #[cfg(feature = "shell-ext")]
    pub true_color: bool,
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
    pub scroll_wheel_enable: bool,
    pub ornaments_enable: bool,
    pub ornaments_dwell_delay_ms: i64,
    pub ornaments_growth_tick_ms: i64,
    pub ornaments_default_theme: String,
    pub ornaments_pillar_ledges: String,
    pub ornaments_pillar_fade: String,
    pub ornaments_vine_sway: bool,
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
            theme_window_corner_radius: 0,
            theme_window_bevel_enable: false,
            theme_menu_corner_radius: 0,
            theme_menu_item_corner_radius: 0,
            theme_menu_item_gap: 0,
            theme_menu_item_inset: 0,
            theme_menu_item_bevel_enable: false,
            theme_menu_item_bevel_thickness: 1,
            theme_scrollbar_track_corner_radius: 0,
            theme_scrollbar_thumb_corner_radius: 0,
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
            #[cfg(feature = "shell-ext")]
            font_fallback_paths: Vec::new(),
            #[cfg(feature = "shell-ext")]
            true_color: true,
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
            scroll_wheel_enable: true,
            ornaments_enable: false,
            ornaments_dwell_delay_ms: 10000,
            ornaments_growth_tick_ms: 125,
            ornaments_default_theme: "by-label".into(),
            ornaments_pillar_ledges: "windows".into(),
            ornaments_pillar_fade: "bayer-dither".into(),
            ornaments_vine_sway: false,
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
    Ttf,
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
    pub fallback_paths: Vec<String>,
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
    pub true_color: bool,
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
    /// False: rio drops every wheel detent before routing.
    pub wheel_enable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OrnamentTheme {
    Moss,
    Pillars,
    Serifs,
    Filigree,
    #[default]
    ByLabel,
}

impl OrnamentTheme {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "moss" => OrnamentTheme::Moss,
            "pillars" => OrnamentTheme::Pillars,
            "serifs" => OrnamentTheme::Serifs,
            "filigree" => OrnamentTheme::Filigree,
            "by-label" => OrnamentTheme::ByLabel,
            _ => return None,
        })
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            OrnamentTheme::Moss => "moss",
            OrnamentTheme::Pillars => "pillars",
            OrnamentTheme::Serifs => "serifs",
            OrnamentTheme::Filigree => "filigree",
            OrnamentTheme::ByLabel => "by-label",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PillarLedges {
    #[default]
    Windows,
    ScreenBottom,
}

impl PillarLedges {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "windows" => Some(PillarLedges::Windows),
            "screen-bottom" => Some(PillarLedges::ScreenBottom),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            PillarLedges::Windows => "windows",
            PillarLedges::ScreenBottom => "screen-bottom",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PillarFade {
    #[default]
    BayerDither,
    SmoothAlpha,
}

impl PillarFade {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "bayer-dither" => Some(PillarFade::BayerDither),
            "smooth-alpha" => Some(PillarFade::SmoothAlpha),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            PillarFade::BayerDither => "bayer-dither",
            PillarFade::SmoothAlpha => "smooth-alpha",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ornaments {
    pub enable: bool,
    pub dwell_delay_ms: u32,
    pub growth_tick_ms: u32,
    pub default_theme: OrnamentTheme,
    pub pillar_ledges: PillarLedges,
    pub pillar_fade: PillarFade,
    pub vine_sway: bool,
}

impl Default for Ornaments {
    fn default() -> Self {
        Self {
            enable: false,
            dwell_delay_ms: 10000,
            growth_tick_ms: 125,
            default_theme: OrnamentTheme::ByLabel,
            pillar_ledges: PillarLedges::Windows,
            pillar_fade: PillarFade::BayerDither,
            vine_sway: false,
        }
    }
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
    pub ornaments: Ornaments,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        validate(&RawDesktopSettings::default()).expect("defaults are valid")
    }
}

impl DesktopSettings {
    /// Back to raw option values (lossless; used by the emitter/codec tests).
    pub fn to_raw(&self) -> RawDesktopSettings {
        let (bg, theme, shadow, font) =
            (&self.background, &self.theme, &self.effects.drop_shadow, &self.shell.font);
        RawDesktopSettings {
            background_image: bg.image.clone(),
            background_fit: bg.fit.as_str().into(),
            background_color: bg.color.as_ref().map(|c| c.raw.clone()),
            theme_preset: theme.preset.as_str().into(),
            theme_colors: theme.colors.iter().map(|(role, c)| (*role, c.raw.clone())).collect(),
            theme_border_width: theme.border_width.into(),
            theme_window_corner_radius: theme.window_corner_radius.into(),
            theme_window_bevel_enable: theme.window_bevel,
            theme_menu_corner_radius: theme.menu_corner_radius.into(),
            theme_menu_item_corner_radius: theme.menu_item_corner_radius.into(),
            theme_menu_item_gap: theme.menu_item_gap.into(),
            theme_menu_item_inset: theme.menu_item_inset.into(),
            theme_menu_item_bevel_enable: theme.menu_item_bevel,
            theme_menu_item_bevel_thickness: theme.menu_item_bevel_thickness.into(),
            theme_scrollbar_track_corner_radius: theme.scrollbar_track_corner_radius.into(),
            theme_scrollbar_thumb_corner_radius: theme.scrollbar_thumb_corner_radius.into(),
            shadow_enable: shadow.enable,
            shadow_offset_x: shadow.offset_x.into(),
            shadow_offset_y: shadow.offset_y.into(),
            shadow_radius: shadow.radius.into(),
            shadow_spread: shadow.spread.into(),
            shadow_color: shadow.color.raw.clone(),
            shadow_opacity: shadow.opacity.into(),
            opacity_focused: self.effects.opacity_focused.into(),
            opacity_unfocused: self.effects.opacity_unfocused.into(),
            font_source: font.source.as_str().into(),
            font_family: font.family.clone(),
            font_path: font.path.clone(),
            #[cfg(feature = "shell-ext")]
            font_fallback_paths: font.fallback_paths.clone(),
            #[cfg(feature = "shell-ext")]
            true_color: self.shell.true_color,
            font_scale: font.scale.into(),
            font_size: font.size.into(),
            font_line_spacing: font.line_spacing.into(),
            font_padding: font.padding.into(),
            font_weight: font.weight.as_str().into(),
            font_antialias: font.antialias,
            mouse_bindings: self.mouse.bindings.iter().map(|b| b.raw.clone()).collect(),
            chord_window_ms: self.mouse.chord_window_ms.into(),
            chord_slop_px: self.mouse.chord_slop_px.into(),
            scroll_lines_per_step: match self.scroll.lines_per_step {
                // An out-of-range value maps to 0 so re-validation rejects it.
                ScrollStep::Lines(n) => RawScrollStep::Int(i64::try_from(n).unwrap_or(0)),
                ScrollStep::Page => RawScrollStep::Str("page".into()),
            },
            scroll_invert: self.scroll.invert,
            scroll_follows_pointer: self.scroll.follows_pointer,
            scroll_wheel_enable: self.scroll.wheel_enable,
            ornaments_enable: self.ornaments.enable,
            ornaments_dwell_delay_ms: self.ornaments.dwell_delay_ms.into(),
            ornaments_growth_tick_ms: self.ornaments.growth_tick_ms.into(),
            ornaments_default_theme: self.ornaments.default_theme.as_str().into(),
            ornaments_pillar_ledges: self.ornaments.pillar_ledges.as_str().into(),
            ornaments_pillar_fade: self.ornaments.pillar_fade.as_str().into(),
            ornaments_vine_sway: self.ornaments.vine_sway,
        }
    }
}

impl FontSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            FontSource::Builtin => "builtin",
            FontSource::Plan9 => "plan9",
            FontSource::Ttf => "ttf",
        }
    }
}

impl FontWeight {
    pub const fn as_str(self) -> &'static str {
        match self {
            FontWeight::Normal => "normal",
            FontWeight::Bold => "bold",
        }
    }
}

impl ColorValue {
    /// Validates a colour and keeps its original spelling.
    pub fn parse(s: &str) -> Result<Self, crate::color::ColorError> {
        Ok(ColorValue { raw: s.to_string(), rgba: Rgba::parse(s)? })
    }
}

/// Absolute guest path: 2…1024 bytes, no control bytes, no empty, `.` or
/// `..` components.
pub fn validate_guest_path(p: &str) -> bool {
    let Some(rest) = p.strip_prefix('/') else { return false };
    (2..=1024).contains(&p.len())
        && !p.bytes().any(|b| b < 0x20 || b == 0x7F)
        && rest.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

fn fail(code: ErrorCode, path: &str, detail: String) -> DesktopError {
    DesktopError { code, path: path.to_string(), detail }
}

fn ranged(v: i64, lo: i64, hi: i64, code: ErrorCode, path: &str) -> Result<i64, DesktopError> {
    if (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(fail(code, path, format!("{v} is outside {lo}..={hi}")))
    }
}

fn unsigned(v: i64, hi: i64, code: ErrorCode, path: &str) -> Result<u32, DesktopError> {
    Ok(ranged(v, 0, hi, code, path)? as u32)
}

fn color(s: &str, path: &str) -> Result<ColorValue, DesktopError> {
    ColorValue::parse(s)
        .map_err(|_| fail(ErrorCode::Color, path, format!("{s:?} is not #RRGGBB or #RRGGBBAA")))
}

fn guest_path(p: &str, path: &str) -> Result<(), DesktopError> {
    if validate_guest_path(p) {
        Ok(())
    } else {
        Err(fail(ErrorCode::Path, path, format!("{p:?} is not a normalized absolute guest path")))
    }
}

pub(crate) fn validate_fallback_paths(paths: &[String]) -> Result<(), DesktopError> {
    if paths.len() > 8 {
        return Err(fail(
            ErrorCode::Path,
            "shell.font.fallbackPaths",
            format!("{} fallback paths exceeds 8", paths.len()),
        ));
    }
    for (i, p) in paths.iter().enumerate() {
        let path = format!("shell.font.fallbackPaths[{i}]");
        guest_path(p, &path)?;
        if !(p.ends_with(".ttf") || p.ends_with(".otf")) {
            return Err(fail(
                ErrorCode::Path,
                &path,
                format!("{p:?} does not end with .ttf or .otf"),
            ));
        }
    }
    Ok(())
}

/// First-failure validation in the order documented in `CONTRACT.md`.
pub fn validate(raw: &RawDesktopSettings) -> Result<DesktopSettings, DesktopError> {
    use ErrorCode as E;
    if let Some(p) = &raw.background_image {
        guest_path(p, "background.image")?;
    }
    let fit = Fit::parse(&raw.background_fit).ok_or_else(|| {
        fail(E::Fit, "background.fit", format!("unknown fit {:?}", raw.background_fit))
    })?;
    let bg_color =
        raw.background_color.as_deref().map(|c| color(c, "background.color")).transpose()?;
    let preset = Preset::parse(&raw.theme_preset).ok_or_else(|| {
        fail(E::Preset, "theme.preset", format!("unknown preset {:?}", raw.theme_preset))
    })?;
    let mut colors = BTreeMap::new();
    for (role, value) in &raw.theme_colors {
        colors.insert(*role, color(value, &format!("theme.colors.{}", role.key()))?);
    }
    let border_width = unsigned(raw.theme_border_width, 16, E::Border, "theme.borderWidth")?;
    let window_corner_radius = unsigned(
        raw.theme_window_corner_radius,
        256,
        E::Radius,
        "theme.window.cornerRadius",
    )?;
    let window_bevel = raw.theme_window_bevel_enable;
    let menu_corner_radius =
        unsigned(raw.theme_menu_corner_radius, 64, E::Radius, "theme.menu.cornerRadius")?;
    let menu_item_corner_radius = unsigned(
        raw.theme_menu_item_corner_radius,
        32,
        E::Radius,
        "theme.menu.itemCornerRadius",
    )?;
    let menu_item_gap =
        unsigned(raw.theme_menu_item_gap, 16, E::MenuLayout, "theme.menu.itemGap")?;
    let menu_item_inset =
        unsigned(raw.theme_menu_item_inset, 16, E::MenuLayout, "theme.menu.itemInset")?;
    let menu_item_bevel_thickness = ranged(
        raw.theme_menu_item_bevel_thickness,
        1,
        8,
        E::Bevel,
        "theme.menu.itemBevel.thickness",
    )? as u32;
    let menu_item_bevel = raw.theme_menu_item_bevel_enable;
    let scrollbar_track_corner_radius = unsigned(
        raw.theme_scrollbar_track_corner_radius,
        32,
        E::Radius,
        "theme.scrollbar.trackCornerRadius",
    )?;
    let scrollbar_thumb_corner_radius = unsigned(
        raw.theme_scrollbar_thumb_corner_radius,
        32,
        E::Radius,
        "theme.scrollbar.thumbCornerRadius",
    )?;
    if window_bevel && border_width < 2 {
        return Err(fail(
            E::Border,
            "theme.borderWidth",
            "a window bevel needs at least two pixels of border width".into(),
        ));
    }
    let offset_x =
        ranged(raw.shadow_offset_x, -128, 128, E::Shadow, "effects.dropShadow.offsetX")? as i32;
    let offset_y =
        ranged(raw.shadow_offset_y, -128, 128, E::Shadow, "effects.dropShadow.offsetY")? as i32;
    let radius = unsigned(raw.shadow_radius, 64, E::Shadow, "effects.dropShadow.radius")?;
    let spread = unsigned(raw.shadow_spread, 32, E::Shadow, "effects.dropShadow.spread")?;
    let shadow_color = color(&raw.shadow_color, "effects.dropShadow.color")?;
    let shadow_opacity =
        unsigned(raw.shadow_opacity, 100, E::Opacity, "effects.dropShadow.opacity")? as u8;
    let focused =
        unsigned(raw.opacity_focused, 100, E::Opacity, "effects.windowOpacity.focused")? as u8;
    let unfocused =
        unsigned(raw.opacity_unfocused, 100, E::Opacity, "effects.windowOpacity.unfocused")? as u8;

    let source = match raw.font_source.as_str() {
        "builtin" => FontSource::Builtin,
        "plan9" => FontSource::Plan9,
        "ttf" => FontSource::Ttf,
        other => {
            return Err(fail(
                E::FontSource,
                "shell.font.source",
                format!("unknown font source {other:?}"),
            ));
        }
    };
    if raw.font_family != "mono" {
        return Err(fail(
            E::FontSource,
            "shell.font.family",
            format!("unknown family {:?}", raw.font_family),
        ));
    }
    if let Some(p) = &raw.font_path {
        guest_path(p, "shell.font.path")?;
    }
    match (source, &raw.font_path) {
        (FontSource::Builtin, Some(_)) => {
            return Err(fail(
                E::FontSource,
                "shell.font.path",
                "builtin font requires a null path".into(),
            ));
        }
        (FontSource::Plan9, None) => {
            return Err(fail(
                E::FontSource,
                "shell.font.path",
                "plan9 font requires a path".into(),
            ));
        }
        (FontSource::Ttf, None) => {
            return Err(fail(
                E::FontSource,
                "shell.font.path",
                "ttf font requires a path".into(),
            ));
        }
        (FontSource::Plan9, Some(p)) if !p.ends_with(".font") => {
            return Err(fail(E::Path, "shell.font.path", format!("{p:?} does not end with .font")));
        }
        (FontSource::Ttf, Some(p)) if !(p.ends_with(".ttf") || p.ends_with(".otf")) => {
            return Err(fail(
                E::Path,
                "shell.font.path",
                format!("{p:?} does not end with .ttf or .otf"),
            ));
        }
        _ => {}
    }
    let fallback_paths: Vec<String> = {
        #[cfg(feature = "shell-ext")]
        {
            raw.font_fallback_paths.clone()
        }
        #[cfg(not(feature = "shell-ext"))]
        {
            Vec::new()
        }
    };
    validate_fallback_paths(&fallback_paths)?;
    let true_color = {
        #[cfg(feature = "shell-ext")]
        {
            raw.true_color
        }
        #[cfg(not(feature = "shell-ext"))]
        {
            true
        }
    };
    let scale = ranged(raw.font_scale, 1, 6, E::FontMetrics, "shell.font.scale")? as u32;
    if raw.font_size != 0 {
        ranged(raw.font_size, 6, 96, E::FontMetrics, "shell.font.size")?;
    }
    let size = raw.font_size as u32;
    let line_spacing =
        unsigned(raw.font_line_spacing, 32, E::FontMetrics, "shell.font.lineSpacing")?;
    let padding = unsigned(raw.font_padding, 32, E::FontMetrics, "shell.font.padding")?;
    let weight = match raw.font_weight.as_str() {
        "normal" => FontWeight::Normal,
        "bold" => FontWeight::Bold,
        other => {
            return Err(fail(
                E::FontWeight,
                "shell.font.weight",
                format!("unknown weight {other:?}"),
            ));
        }
    };

    let bindings = crate::binding::parse_list(&raw.mouse_bindings)?;
    let chord_window_ms =
        unsigned(raw.chord_window_ms, 250, E::ChordTiming, "input.mouse.chordWindowMs")?;
    let chord_slop_px = unsigned(raw.chord_slop_px, 32, E::ChordTiming, "input.mouse.chordSlopPx")?;
    let lines_per_step = match &raw.scroll_lines_per_step {
        RawScrollStep::Int(n) if *n >= 1 => ScrollStep::Lines(*n as u64),
        RawScrollStep::Str(s) if s == "page" => ScrollStep::Page,
        other => {
            return Err(fail(
                E::Scroll,
                "input.scroll.linesPerStep",
                format!("{other:?} is not a positive integer or \"page\""),
            ));
        }
    };
    let dwell_delay_ms = ranged(
        raw.ornaments_dwell_delay_ms,
        0,
        3_600_000,
        E::OrnamentTiming,
        "ornaments.dwellDelayMs",
    )? as u32;
    let growth_tick_ms = ranged(
        raw.ornaments_growth_tick_ms,
        10,
        2000,
        E::OrnamentTiming,
        "ornaments.growthTickMs",
    )? as u32;
    let default_theme = OrnamentTheme::parse(&raw.ornaments_default_theme).ok_or_else(|| {
        fail(
            E::OrnamentTheme,
            "ornaments.defaultTheme",
            format!("unknown ornament theme {:?}", raw.ornaments_default_theme),
        )
    })?;
    let pillar_ledges = PillarLedges::parse(&raw.ornaments_pillar_ledges).ok_or_else(|| {
        fail(
            E::OrnamentPillar,
            "ornaments.pillarLedges",
            format!("unknown pillar ledges {:?}", raw.ornaments_pillar_ledges),
        )
    })?;
    let pillar_fade = PillarFade::parse(&raw.ornaments_pillar_fade).ok_or_else(|| {
        fail(
            E::OrnamentPillar,
            "ornaments.pillarFade",
            format!("unknown pillar fade {:?}", raw.ornaments_pillar_fade),
        )
    })?;

    Ok(DesktopSettings {
        background: Background { image: raw.background_image.clone(), fit, color: bg_color },
        theme: Theme {
            preset,
            colors,
            border_width,
            window_corner_radius,
            window_bevel,
            menu_corner_radius,
            menu_item_corner_radius,
            menu_item_gap,
            menu_item_inset,
            menu_item_bevel,
            menu_item_bevel_thickness,
            scrollbar_track_corner_radius,
            scrollbar_thumb_corner_radius,
        },
        effects: Effects {
            drop_shadow: DropShadow {
                enable: raw.shadow_enable,
                offset_x,
                offset_y,
                radius,
                spread,
                color: shadow_color,
                opacity: shadow_opacity,
            },
            opacity_focused: focused,
            opacity_unfocused: unfocused,
        },
        shell: Shell {
            font: ShellFont {
                source,
                family: raw.font_family.clone(),
                path: raw.font_path.clone(),
                fallback_paths,
                scale,
                size,
                line_spacing,
                padding,
                weight,
                antialias: raw.font_antialias,
            },
            true_color,
        },
        mouse: MouseInput { bindings, chord_window_ms, chord_slop_px },
        scroll: Scroll {
            lines_per_step,
            invert: raw.scroll_invert,
            follows_pointer: raw.scroll_follows_pointer,
            wheel_enable: raw.scroll_wheel_enable,
        },
        ornaments: Ornaments {
            enable: raw.ornaments_enable,
            dwell_delay_ms,
            growth_tick_ms,
            default_theme,
            pillar_ledges,
            pillar_fade,
            vine_sway: raw.ornaments_vine_sway,
        },
    })
}
