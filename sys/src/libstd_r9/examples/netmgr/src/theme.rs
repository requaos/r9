//! Netmgr colours derived from the active resolved desktop palette.

use r9_desktop_config::{
    ColorRole as R, Palette, Preset, ResolvedDesktop, load_active_resolved,
};

use crate::canvas::Rgba;

fn convert(c: r9_desktop_config::Rgba) -> Rgba {
    Rgba { r: c.r, g: c.g, b: c.b, a: c.a }
}

fn blend(a: Rgba, b: Rgba, t: u32) -> Rgba {
    let mix = |x: u8, y: u8| ((u32::from(x) * (100 - t) + u32::from(y) * t) / 100) as u8;
    Rgba { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: 255 }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub bg: Rgba,
    pub panel_bg: Rgba,
    pub panel_border: Rgba,
    pub tile_bg: Rgba,
    pub tile_selected: Rgba,
    pub accent: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub error: Rgba,
    pub ok: Rgba,
    pub button_bg: Rgba,
    pub button_border: Rgba,
    pub row_bg: Rgba,
    pub row_selected: Rgba,
    pub menu_bg: Rgba,
    pub menu_border: Rgba,
    pub menu_text: Rgba,
    pub menu_hover: Rgba,
    pub menu_hover_text: Rgba,
    pub dialog_bg: Rgba,
    pub dialog_border: Rgba,
    pub input_bg: Rgba,
    pub icon_off: Rgba,
    pub icon_down: Rgba,
    pub icon_up: Rgba,
    pub icon_wave_weak: Rgba,
    pub icon_wave_mid: Rgba,
    pub icon_wave_strong: Rgba,
    pub icon_lock: Rgba,
    pub icon_open: Rgba,
    pub icon_key: Rgba,
    pub icon_check: Rgba,
    pub icon_dark: Rgba,
}

impl Theme {
    pub fn active() -> Self {
        Self::from_resolved(&load_active_resolved())
    }

    pub fn preset(preset: Preset) -> Self {
        Self::from_palette(&Palette::preset(preset))
    }

    pub fn from_resolved(resolved: &ResolvedDesktop) -> Self {
        Self::from_palette(&resolved.palette)
    }

    pub fn from_palette(p: &Palette) -> Self {
        let bg = convert(p.get(R::WindowBg));
        let fg = convert(p.get(R::WindowFg));
        let accent = convert(p.get(R::FocusBorder));
        let muted = convert(p.get(R::TitleIdle));
        let error = convert(p.get(R::Sweep));
        let ok = convert(p.get(R::MenuBorder));
        let warning = blend(ok, error, 50);
        let panel_bg = convert(p.get(R::TitleBg));
        let tile_bg = convert(p.get(R::ScrollBg));
        let selected = convert(p.get(R::SelectionBg));
        let pointer_outline = convert(p.get(R::PointerOutline));
        Self {
            bg,
            panel_bg,
            panel_border: convert(p.get(R::IdleBorder)),
            tile_bg,
            tile_selected: selected,
            accent,
            fg,
            muted,
            error,
            ok,
            button_bg: tile_bg,
            button_border: accent,
            row_bg: bg,
            row_selected: selected,
            menu_bg: convert(p.get(R::MenuBg)),
            menu_border: convert(p.get(R::MenuBorder)),
            menu_text: convert(p.get(R::MenuText)),
            menu_hover: convert(p.get(R::MenuHover)),
            menu_hover_text: convert(p.get(R::MenuHoverText)),
            dialog_bg: panel_bg,
            dialog_border: accent,
            input_bg: bg,
            icon_off: muted,
            icon_down: error,
            icon_up: ok,
            icon_wave_weak: warning,
            icon_wave_mid: accent,
            icon_wave_strong: ok,
            icon_lock: warning,
            icon_open: accent,
            icon_key: blend(warning, fg, 35),
            icon_check: ok,
            icon_dark: pointer_outline,
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::preset(Preset::Plan9Classic)
    }
}
