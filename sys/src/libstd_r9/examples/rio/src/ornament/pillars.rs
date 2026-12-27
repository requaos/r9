//! Minimal deterministic Pillars placeholder (replaced by the O2.2 theme agent).
//! Emits a small exterior left shaft and top capital; tracks landing geometry
//! for ledge/environment revalidation.

use r9_desktop_config::{OrnamentTheme, PillarLedges, Rgba};
use r9_draw::geom::Rectangle;

use super::math::REFERENCE_QUANTUM_MS;
use super::raster::push_rect;
use super::{
    MAX_PILLAR_COLUMNS_PER_WINDOW, OrnamentOverflow, OrnamentQuad, ResourceRequest,
    ThemeContext, ThemeGenerator,
};

const PLACEHOLDER_MATURE_MS: u64 = 1_500;
const COLUMN_SPACING: i64 = 80;

#[derive(Debug)]
pub struct PillarsTheme {
    elapsed_ms: u64,
    landing_y: i32,
}

impl PillarsTheme {
    fn compute_landing(ctx: &ThemeContext<'_>) -> i32 {
        let screen = ctx.screen.canonical();
        let outer = ctx.outer.canonical();
        if ctx.pillar_ledges == PillarLedges::ScreenBottom {
            return screen.max.y;
        }
        let mut best = screen.max.y;
        let mut found = false;
        for ledge in ctx.ledges {
            let l = ledge.canonical();
            if l.is_empty() {
                continue;
            }
            if l.min.y >= outer.max.y && (!found || l.min.y < best) {
                best = l.min.y;
                found = true;
            }
        }
        best
    }

    fn columns(outer: Rectangle) -> Result<usize, OrnamentOverflow> {
        let outer = outer.canonical();
        let dx = (outer.max.x as i64 - outer.min.x as i64).max(0);
        let count = dx / COLUMN_SPACING + 2;
        if count > MAX_PILLAR_COLUMNS_PER_WINDOW as i64 {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        Ok(count as usize)
    }
}

impl ThemeGenerator for PillarsTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        let columns = Self::columns(ctx.outer)?;
        Ok(ResourceRequest {
            bytes: 3_072 + columns.saturating_mul(64),
            grid_bytes: 0,
        })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        let _ = Self::columns(ctx.outer)?;
        Ok(Self {
            elapsed_ms: 0,
            landing_y: Self::compute_landing(ctx),
        })
    }

    fn advance(&mut self, dt_ms: u64, _ctx: &ThemeContext<'_>) -> Result<(), OrnamentOverflow> {
        self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
        Ok(())
    }

    fn sync_environment(&mut self, ctx: &ThemeContext<'_>) -> Result<bool, OrnamentOverflow> {
        let landing = Self::compute_landing(ctx);
        if landing == self.landing_y {
            Ok(false)
        } else {
            self.landing_y = landing;
            Ok(true)
        }
    }

    fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let outer = ctx.outer.canonical();
        let screen = ctx.screen.canonical();
        let shaft_y1 = self.landing_y.clamp(outer.min.y, screen.max.y);
        let shaft = Rectangle::from_coords(
            outer.min.x.saturating_sub(4),
            outer.min.y,
            outer.min.x,
            shaft_y1,
        );
        let color = Rgba::rgb(148, 140, 124);
        push_rect(outer, screen, shaft, color, out)?;
        let grow = (self.elapsed_ms / REFERENCE_QUANTUM_MS).min(20) as i32;
        let capital = Rectangle::from_coords(
            outer.min.x,
            outer.min.y.saturating_sub(3),
            outer.min.x.saturating_add(6 + grow),
            outer.min.y,
        );
        push_rect(outer, screen, capital, color, out)
    }

    fn is_mature(&self) -> bool {
        self.elapsed_ms >= PLACEHOLDER_MATURE_MS
    }

    fn allocated_bytes(&self) -> usize {
        0
    }
}
