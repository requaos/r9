//! Resolved theme roles for the native desktop, wsys and GPUI, plus the
//! three wire packings a role colour takes (design §2 and §6).

use guitools::pixel::Rgba as Px;
use r9_desktop_config::{ColorRole, Palette, ResolvedDesktop, Rgba};
use r9_draw::color::Color;

/// Every colour role a renderer needs, plus the border width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub desktop: Rgba,
    pub window_bg: Rgba,
    pub window_bg_unfocused: Rgba,
    pub window_fg: Rgba,
    /// Text insertion caret (`cursor` role); never the mouse pointer.
    pub caret: Rgba,
    pub focus_border: Rgba,
    pub idle_border: Rgba,
    pub scroll_bg: Rgba,
    pub scroll_thumb: Rgba,
    pub scroll_rule: Rgba,
    pub menu_bg: Rgba,
    pub menu_border: Rgba,
    pub menu_hover: Rgba,
    pub menu_text: Rgba,
    pub menu_hover_text: Rgba,
    pub sweep: Rgba,
    pub selection_bg: Rgba,
    pub selection_fg: Rgba,
    pub pointer_fill: Rgba,
    pub pointer_outline: Rgba,
    pub title_bg: Rgba,
    pub title_focused: Rgba,
    pub title_idle: Rgba,
    pub gpu_placeholder: Rgba,
    pub vdbar_bg: Rgba,
    pub vdbar_active: Rgba,
    pub vdbar_tab: Rgba,
    pub vdbar_text: Rgba,
    pub vdbar_badge: Rgba,
    pub border_width: u32,
}

/// `plan9-classic` in `ColorRole::ALL` order: the native `COL_*` values.
const CLASSIC: [u32; ColorRole::COUNT] = [
    0x777777, // desktop
    0xFFFFFF, // windowBg
    0xFFFFFF, // windowBgUnfocused
    0x000000, // windowFg
    0x000000, // cursor
    0x55AAAA, // focusBorder
    0x9EEEEE, // idleBorder
    0xCCCCCC, // scrollBg
    0x777777, // scrollThumb
    0x888888, // scrollRule
    0xEAFFEA, // menuBg
    0x448844, // menuBorder
    0x448844, // menuHover
    0x000000, // menuText
    0xFFFFFF, // menuHoverText
    0xDC3030, // sweep
    0x9EEEEE, // selectionBg
    0x000000, // selectionFg
    0xFFFFFF, // pointerFill
    0x000000, // pointerOutline
    0xD6D6D6, // titleBg
    0x0F766E, // titleFocused
    0x64748B, // titleIdle
    0x2A2A2A, // gpuPlaceholder
    0x1F2938, // vdbarBg
    0x2E7D32, // vdbarActive
    0x3B4A5F, // vdbarTab
    0xFFFFFF, // vdbarText
    0x0B1220, // vdbarBadge
];

/// The classic native border width (`window::BORDER_PX`).
pub const CLASSIC_BORDER_WIDTH: u32 = 4;

impl Theme {
    pub fn from_resolved(resolved: &ResolvedDesktop) -> Self {
        Self::from_palette(&resolved.palette, resolved.border_width)
    }

    pub fn from_palette(p: &Palette, border_width: u32) -> Self {
        use ColorRole as R;
        Self {
            desktop: p.get(R::Desktop),
            window_bg: p.get(R::WindowBg),
            window_bg_unfocused: p.get(R::WindowBgUnfocused),
            window_fg: p.get(R::WindowFg),
            caret: p.get(R::Cursor),
            focus_border: p.get(R::FocusBorder),
            idle_border: p.get(R::IdleBorder),
            scroll_bg: p.get(R::ScrollBg),
            scroll_thumb: p.get(R::ScrollThumb),
            scroll_rule: p.get(R::ScrollRule),
            menu_bg: p.get(R::MenuBg),
            menu_border: p.get(R::MenuBorder),
            menu_hover: p.get(R::MenuHover),
            menu_text: p.get(R::MenuText),
            menu_hover_text: p.get(R::MenuHoverText),
            sweep: p.get(R::Sweep),
            selection_bg: p.get(R::SelectionBg),
            selection_fg: p.get(R::SelectionFg),
            pointer_fill: p.get(R::PointerFill),
            pointer_outline: p.get(R::PointerOutline),
            title_bg: p.get(R::TitleBg),
            title_focused: p.get(R::TitleFocused),
            title_idle: p.get(R::TitleIdle),
            gpu_placeholder: p.get(R::GpuPlaceholder),
            vdbar_bg: p.get(R::VdbarBg),
            vdbar_active: p.get(R::VdbarActive),
            vdbar_tab: p.get(R::VdbarTab),
            vdbar_text: p.get(R::VdbarText),
            vdbar_badge: p.get(R::VdbarBadge),
            border_width,
        }
    }

    /// The `plan9-classic` palette, independent of `Palette::preset`.
    pub fn classic_palette() -> Palette {
        Palette(CLASSIC.map(Rgba::from_rgb24))
    }

    /// Pixel-for-pixel today's native desktop.
    pub fn classic() -> Self {
        Self::from_palette(&Self::classic_palette(), CLASSIC_BORDER_WIDTH)
    }

    pub fn get(&self, role: ColorRole) -> Rgba {
        use ColorRole as R;
        match role {
            R::Desktop => self.desktop,
            R::WindowBg => self.window_bg,
            R::WindowBgUnfocused => self.window_bg_unfocused,
            R::WindowFg => self.window_fg,
            R::Cursor => self.caret,
            R::FocusBorder => self.focus_border,
            R::IdleBorder => self.idle_border,
            R::ScrollBg => self.scroll_bg,
            R::ScrollThumb => self.scroll_thumb,
            R::ScrollRule => self.scroll_rule,
            R::MenuBg => self.menu_bg,
            R::MenuBorder => self.menu_border,
            R::MenuHover => self.menu_hover,
            R::MenuText => self.menu_text,
            R::MenuHoverText => self.menu_hover_text,
            R::Sweep => self.sweep,
            R::SelectionBg => self.selection_bg,
            R::SelectionFg => self.selection_fg,
            R::PointerFill => self.pointer_fill,
            R::PointerOutline => self.pointer_outline,
            R::TitleBg => self.title_bg,
            R::TitleFocused => self.title_focused,
            R::TitleIdle => self.title_idle,
            R::GpuPlaceholder => self.gpu_placeholder,
            R::VdbarBg => self.vdbar_bg,
            R::VdbarActive => self.vdbar_active,
            R::VdbarTab => self.vdbar_tab,
            R::VdbarText => self.vdbar_text,
            R::VdbarBadge => self.vdbar_badge,
        }
    }

    pub fn palette(&self) -> Palette {
        let mut out = [Rgba::rgb(0, 0, 0); ColorRole::COUNT];
        for &role in ColorRole::ALL {
            out[role as usize] = self.get(role);
        }
        Palette(out)
    }

    pub fn border(&self, focused: bool) -> Rgba {
        if focused { self.focus_border } else { self.idle_border }
    }

    pub fn window_background(&self, focused: bool) -> Rgba {
        if focused { self.window_bg } else { self.window_bg_unfocused }
    }

    /// The titlebar label bar colour.
    pub fn title_label(&self, focused: bool) -> Rgba {
        if focused { self.title_focused } else { self.title_idle }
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

/// Native `upload_rect` / devdraw RGBA32 wire bytes.
pub const fn upload_rgba(c: Rgba) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

/// `guitools::canvas::paint` (`Image::wire_bgra`) wire bytes.
pub const fn paint_bgra(c: Rgba) -> [u8; 4] {
    [c.b, c.g, c.r, c.a]
}

/// Software raster pixel, straight alpha.
pub const fn to_pixel(c: Rgba) -> Px {
    crate::effects::px(c)
}
