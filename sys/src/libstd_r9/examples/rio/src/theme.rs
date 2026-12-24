//! rio-specific wire byte orders and raster pixel conversion.
//!
//! The shared role/geometry model lives in [`r9_gpui::theme`]. rio re-exports
//! it here so existing `rio::theme::*` callers keep working, and keeps only
//! the app-specific packings below.

use guitools::pixel::Rgba as Px;
use r9_desktop_config::Rgba;

pub use r9_gpui::theme::{
    CLASSIC_BORDER_WIDTH, Theme, bevel_highlight, bevel_shadow, to_draw_color, upload_rgba,
};

/// B,G,R,A bytes (`guitools::pixel::Image::wire_bgra`, Plan 9 `a8r8g8b8` order).
pub const fn paint_bgra(c: Rgba) -> [u8; 4] {
    [c.b, c.g, c.r, c.a]
}

/// Software raster pixel, straight alpha.
pub const fn to_pixel(c: Rgba) -> Px {
    crate::effects::px(c)
}
