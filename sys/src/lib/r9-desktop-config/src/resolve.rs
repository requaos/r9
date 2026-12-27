//! Runtime resolution: presets, inheritance, aliases, binding masks.

use crate::binding::MouseBinding;
use crate::color::{ColorRole, Rgba};
use crate::settings::{DesktopSettings, Fit, FontSource, FontWeight, Ornaments, Preset, ScrollStep};

/// Fully resolved palette, indexed by `ColorRole as usize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette(pub [Rgba; ColorRole::COUNT]);

impl Palette {
    /// Preset values from design §2 with `=` inheritance applied.
    pub fn preset(preset: Preset) -> Palette {
        let table = match preset {
            Preset::Plan9Classic => &CLASSIC,
            Preset::Dark => &DARK,
            Preset::Light => &LIGHT,
        };
        let mut out = [Rgba::rgb(0, 0, 0); ColorRole::COUNT];
        for (slot, rgb) in out.iter_mut().zip(table) {
            *slot = Rgba::from_rgb24(*rgb);
        }
        let mut palette = Palette(out);
        palette.inherit(&[]);
        palette
    }

    // Fills null-following roles from their resolved parents unless overridden.
    fn inherit(&mut self, overridden: &[ColorRole]) {
        for (child, parent) in [
            (ColorRole::WindowBgUnfocused, ColorRole::WindowBg),
            (ColorRole::Cursor, ColorRole::WindowFg),
            (ColorRole::MenuItemBg, ColorRole::MenuBg),
        ] {
            if !overridden.contains(&child) {
                self.0[child as usize] = self.get(parent);
            }
        }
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
    Ttf {
        path: String,
        fallback_paths: Vec<String>,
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
    pub wheel_enable: bool,
}

/// The immutable snapshot `rio` swaps in between frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDesktop {
    /// Desktop role already flattened to opaque (translucent override is
    /// composited over the preset desktop colour).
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
    /// `None` when disabled or the final alpha is zero.
    pub shadow: Option<ShadowSpec>,
    pub opacity_focused: u8,
    pub opacity_unfocused: u8,
    pub wallpaper: Option<WallpaperSpec>,
    pub font: FontSpec,
    pub true_color: bool,
    pub input: InputSpec,
    pub ornaments: Ornaments,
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
    let preset = Palette::preset(settings.theme.preset);
    let mut palette = preset.clone();
    for (role, value) in &settings.theme.colors {
        palette.0[*role as usize] = value.rgba;
    }
    if let Some(c) = &settings.background.color {
        palette.0[ColorRole::Desktop as usize] = c.rgba;
    }
    let desktop = palette.get(ColorRole::Desktop);
    palette.0[ColorRole::Desktop as usize] = desktop.over_opaque(preset.get(ColorRole::Desktop));
    let overridden: Vec<ColorRole> = settings.theme.colors.keys().copied().collect();
    palette.inherit(&overridden);

    let ds = &settings.effects.drop_shadow;
    let alpha = ((ds.color.rgba.a as u32 * ds.opacity as u32 + 50) / 100) as u8;
    let shadow = (ds.enable && alpha > 0).then_some(ShadowSpec {
        offset_x: ds.offset_x,
        offset_y: ds.offset_y,
        radius: ds.radius,
        spread: ds.spread,
        color: Rgba { a: alpha, ..ds.color.rgba },
    });

    let f = &settings.shell.font;
    let font = match (&f.source, &f.path) {
        (FontSource::Plan9, Some(path)) => FontSpec::Plan9 {
            path: path.clone(),
            scale: f.scale,
            size: f.size,
            line_spacing: f.line_spacing,
            padding: f.padding,
            weight: f.weight,
            antialias: f.antialias,
        },
        (FontSource::Ttf, Some(path)) => FontSpec::Ttf {
            path: path.clone(),
            fallback_paths: f.fallback_paths.clone(),
            scale: f.scale,
            size: f.size,
            line_spacing: f.line_spacing,
            padding: f.padding,
            weight: f.weight,
            antialias: f.antialias,
        },
        _ => FontSpec::Builtin {
            scale: f.scale,
            size: f.size,
            line_spacing: f.line_spacing,
            padding: f.padding,
            weight: f.weight,
            antialias: f.antialias,
        },
    };

    ResolvedDesktop {
        palette,
        border_width: settings.theme.border_width,
        window_corner_radius: settings.theme.window_corner_radius,
        window_bevel: settings.theme.window_bevel,
        menu_corner_radius: settings.theme.menu_corner_radius,
        menu_item_corner_radius: settings.theme.menu_item_corner_radius,
        menu_item_gap: settings.theme.menu_item_gap,
        menu_item_inset: settings.theme.menu_item_inset,
        menu_item_bevel: settings.theme.menu_item_bevel,
        menu_item_bevel_thickness: settings.theme.menu_item_bevel_thickness,
        scrollbar_track_corner_radius: settings.theme.scrollbar_track_corner_radius,
        scrollbar_thumb_corner_radius: settings.theme.scrollbar_thumb_corner_radius,
        shadow,
        opacity_focused: settings.effects.opacity_focused,
        opacity_unfocused: settings.effects.opacity_unfocused,
        wallpaper: settings.background.image.as_ref().map(|path| WallpaperSpec {
            path: path.clone(),
            fit: settings.background.fit.resolved(),
        }),
        font,
        true_color: settings.shell.true_color,
        input: InputSpec {
            bindings: settings.mouse.bindings.clone(),
            chord_window_ms: settings.mouse.chord_window_ms,
            chord_slop_px: settings.mouse.chord_slop_px,
            lines_per_step: settings.scroll.lines_per_step,
            invert: settings.scroll.invert,
            follows_pointer: settings.scroll.follows_pointer,
            wheel_enable: settings.scroll.wheel_enable,
        },
        ornaments: settings.ornaments.clone(),
    }
}

// Design §2 palette in `ColorRole::ALL` order; `=` roles are filled by `inherit`.
const CLASSIC: [u32; ColorRole::COUNT] = [
    0x777777, 0xFFFFFF, 0, 0x000000, 0, 0x55AAAA, 0x9EEEEE, 0xCCCCCC, 0x777777, 0x888888, 0xEAFFEA,
    0xEAFFEA, 0x448844, 0x448844, 0x000000, 0xFFFFFF, 0xDC3030, 0x9EEEEE, 0x000000, 0xFFFFFF,
    0x000000, 0xD6D6D6, 0x0F766E, 0x64748B, 0x2A2A2A, 0x1F2938, 0x2E7D32, 0x3B4A5F, 0xFFFFFF,
    0x0B1220,
];
const DARK: [u32; ColorRole::COUNT] = [
    0x181B20, 0x22262D, 0, 0xE8EDF2, 0, 0x65C5BB, 0x495563, 0x333B45, 0x8297AB, 0x566578, 0x273139,
    0x273139, 0x65C5BB, 0x28665F, 0xE8EDF2, 0xFFFFFF, 0xFF796C, 0x365E75, 0xFFFFFF, 0xFFFFFF,
    0x101317, 0x303943, 0x65C5BB, 0x9AACBD, 0x181B20, 0x11161B, 0x28665F, 0x394655, 0xE8EDF2,
    0x070B10,
];
const LIGHT: [u32; ColorRole::COUNT] = [
    0xDDE4EA, 0xFFFFFF, 0, 0x18222B, 0, 0x287E89, 0xA8C6CD, 0xDCE4E9, 0x718795, 0x9EAFBA, 0xF4FAF7,
    0xF4FAF7, 0x357666, 0x357666, 0x18222B, 0xFFFFFF, 0xBD3232, 0xBAE4EC, 0x18222B, 0xFFFFFF,
    0x18222B, 0xE6EEF2, 0x287E89, 0x586F7D, 0xDDE4EA, 0xD2E0E7, 0x92D5CC, 0xBACAD5, 0x18222B,
    0x357666,
];
