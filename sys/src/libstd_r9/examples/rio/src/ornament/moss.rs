//! Minimal deterministic Moss placeholder (replaced by the O2.1 theme agent).
//! Emits a small exterior top band and reports sway eligibility at maturity.

use r9_desktop_config::{OrnamentTheme, Rgba};
use r9_draw::geom::Rectangle;

use super::math::{REFERENCE_QUANTUM_MS, mix_seed};
use super::raster::push_rect;
use super::{
    MAX_MOSS_BORDER_CELLS, OrnamentOverflow, OrnamentQuad, ResourceRequest, ThemeContext,
    ThemeGenerator,
};

const SALT: u64 = 0x4D4F_5353;
const PLACEHOLDER_MATURE_MS: u64 = 2_000;

#[derive(Debug)]
pub struct MossTheme {
    elapsed_ms: u64,
    seed: u64,
}

impl MossTheme {
    fn seed_for(ctx: &ThemeContext<'_>) -> u64 {
        mix_seed(ctx.id, ctx.outer, SALT)
    }

    fn border_cells(outer: Rectangle) -> Result<usize, OrnamentOverflow> {
        let outer = outer.canonical();
        let dx = (outer.max.x as i64 - outer.min.x as i64).max(0);
        let dy = (outer.max.y as i64 - outer.min.y as i64).max(0);
        let perimeter = dx.checked_add(dy).and_then(|v| v.checked_mul(2));
        let Some(cells) = perimeter else {
            return Err(OrnamentOverflow::CollectionBudget);
        };
        if cells > MAX_MOSS_BORDER_CELLS as i64 {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        Ok(cells as usize)
    }
}

impl ThemeGenerator for MossTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        let cells = Self::border_cells(ctx.outer)?;
        Ok(ResourceRequest {
            bytes: 2_048 + cells.saturating_mul(2),
            grid_bytes: 0,
        })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        let _ = Self::border_cells(ctx.outer)?;
        Ok(Self {
            elapsed_ms: 0,
            seed: Self::seed_for(ctx),
        })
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
        let offset = (self.seed % 7) as i32;
        let growth = (self.elapsed_ms / REFERENCE_QUANTUM_MS).min(24) as i32;
        let width = 10 + growth;
        let sway = if ctx.vine_sway && self.has_eligible_sway() {
            (((self.elapsed_ms / REFERENCE_QUANTUM_MS) / 8) % 3) as i32
        } else {
            0
        };
        let x0 = outer.min.x.saturating_add(offset + sway);
        let x1 = x0.saturating_add(width);
        let rect = Rectangle::from_coords(
            x0,
            outer.min.y.saturating_sub(3),
            x1,
            outer.min.y,
        );
        let color = Rgba::rgb(92, 124, 66);
        push_rect(outer, ctx.screen, rect, color, out)
    }

    fn is_mature(&self) -> bool {
        self.elapsed_ms >= PLACEHOLDER_MATURE_MS
    }

    fn has_eligible_sway(&self) -> bool {
        self.elapsed_ms >= PLACEHOLDER_MATURE_MS
    }

    fn allocated_bytes(&self) -> usize {
        0
    }
}
