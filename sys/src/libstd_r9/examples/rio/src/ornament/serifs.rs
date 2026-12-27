//! Minimal deterministic Serif placeholder (replaced by the O2.3 theme agent).
//! Emits a small exterior right-side band at elapsed >= 0; reports a checked
//! geometry-derived reservation so aggregate memory pressure is exercised.

use r9_desktop_config::{OrnamentTheme, Rgba};
use r9_draw::geom::Rectangle;

use super::math::REFERENCE_QUANTUM_MS;
use super::raster::push_rect;
use super::{
    OrnamentOverflow, OrnamentQuad, ResourceRequest, ThemeContext, ThemeGenerator,
};

const PLACEHOLDER_MATURE_MS: u64 = 1_500;

#[derive(Debug)]
pub struct SerifSketchTheme {
    elapsed_ms: u64,
}

fn request_bytes(outer: Rectangle) -> usize {
    let outer = outer.canonical();
    let dx = (outer.max.x as i64 - outer.min.x as i64).max(0) as u128;
    let dy = (outer.max.y as i64 - outer.min.y as i64).max(0) as u128;
    let bytes = 3_072u128 + dx.saturating_mul(dy) / 8;
    bytes.min(usize::MAX as u128) as usize
}

impl ThemeGenerator for SerifSketchTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        Ok(ResourceRequest {
            bytes: request_bytes(ctx.outer),
            grid_bytes: 0,
        })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        Ok(Self { elapsed_ms: 0 })
    }

    fn advance(&mut self, dt_ms: u64, _ctx: &ThemeContext<'_>) -> Result<(), OrnamentOverflow> {
        self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
        Ok(())
    }

    fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let outer = ctx.outer.canonical();
        let grow = (self.elapsed_ms / REFERENCE_QUANTUM_MS).min(20) as i32;
        let rect = Rectangle::from_coords(
            outer.max.x,
            outer.min.y,
            outer.max.x.saturating_add(4),
            outer.min.y.saturating_add(10 + grow),
        );
        let color = Rgba::rgb(112, 98, 84);
        push_rect(outer, ctx.screen, rect, color, out)
    }

    fn is_mature(&self) -> bool {
        self.elapsed_ms >= PLACEHOLDER_MATURE_MS
    }

    fn allocated_bytes(&self) -> usize {
        0
    }
}
