//! Guitools colours derived from the active resolved desktop palette.

use r9_desktop_config::{
    ColorRole as R, Palette, Preset, ResolvedDesktop, load_active_resolved,
};

use crate::pixel::Rgba;

fn convert(c: r9_desktop_config::Rgba) -> Rgba {
    Rgba { r: c.r, g: c.g, b: c.b, a: c.a }
}

pub(crate) fn mix(a: Rgba, b: Rgba, t: u32) -> Rgba {
    let t = t.min(100);
    let mix_chan = |x: u8, y: u8| ((u32::from(x) * (100 - t) + u32::from(y) * t) / 100) as u8;
    Rgba {
        r: mix_chan(a.r, b.r),
        g: mix_chan(a.g, b.g),
        b: mix_chan(a.b, b.b),
        a: mix_chan(a.a, b.a),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub bg: Rgba,
    pub panel_bg: Rgba,
    pub panel_border: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub selection_bg: Rgba,
    pub selection_fg: Rgba,
    pub tile_bg: Rgba,
    pub row_bg: Rgba,
    pub graph_bg: Rgba,
    pub graph_grid: Rgba,
    pub graph_border: Rgba,
    pub button_bg: Rgba,
    pub button_border: Rgba,
    pub input_bg: Rgba,
    pub dialog_bg: Rgba,
    pub dialog_border: Rgba,
    pub menu_bg: Rgba,
    pub menu_border: Rgba,
    pub menu_text: Rgba,
    pub menu_hover: Rgba,
    pub menu_hover_text: Rgba,
    pub ok: Rgba,
    pub error: Rgba,
    pub warning: Rgba,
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
        let warning = mix(ok, error, 50);
        let panel_bg = convert(p.get(R::TitleBg));
        let tile_bg = convert(p.get(R::ScrollBg));
        let graph_bg = mix(bg, panel_bg, 50);
        let graph_grid = mix(tile_bg, muted, 35);
        Self {
            bg,
            panel_bg,
            panel_border: convert(p.get(R::IdleBorder)),
            fg,
            muted,
            accent,
            selection_bg: convert(p.get(R::SelectionBg)),
            selection_fg: convert(p.get(R::SelectionFg)),
            tile_bg,
            row_bg: bg,
            graph_bg,
            graph_grid,
            graph_border: convert(p.get(R::IdleBorder)),
            button_bg: tile_bg,
            button_border: accent,
            input_bg: bg,
            dialog_bg: panel_bg,
            dialog_border: accent,
            menu_bg: convert(p.get(R::MenuBg)),
            menu_border: convert(p.get(R::MenuBorder)),
            menu_text: convert(p.get(R::MenuText)),
            menu_hover: convert(p.get(R::MenuHover)),
            menu_hover_text: convert(p.get(R::MenuHoverText)),
            ok,
            error,
            warning,
            icon_dark: convert(p.get(R::PointerOutline)),
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::preset(Preset::Plan9Classic)
    }
}
