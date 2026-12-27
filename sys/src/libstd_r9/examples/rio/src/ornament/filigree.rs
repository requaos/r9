//! Minimal deterministic Filigree placeholder (replaced by the O2.4 theme agent).
//! Reports a checked geometry-derived occupancy grid reservation and emits a
//! small exterior bottom band.

use r9_desktop_config::{OrnamentTheme, Rgba};
use r9_draw::geom::Rectangle;

use super::math::REFERENCE_QUANTUM_MS;
use super::raster::push_rect;
use super::{
    MAX_OCCUPANCY_GRID_BYTES, MAX_OCCUPANCY_GRID_CELLS, OrnamentOverflow, OrnamentQuad,
    ResourceRequest, ThemeContext, ThemeGenerator,
};

const PLACEHOLDER_MATURE_MS: u64 = 1_500;
const GRID_MARGIN: i64 = 24;
const CELL_PX: i64 = 3;
const CELL_BYTES: i64 = 4;

fn grid_bytes_for(outer: Rectangle) -> Result<usize, OrnamentOverflow> {
    let outer = outer.canonical();
    let w = (outer.max.x as i64 - outer.min.x as i64)
        .checked_add(GRID_MARGIN * 2)
        .ok_or(OrnamentOverflow::GridBudget)?;
    let h = (outer.max.y as i64 - outer.min.y as i64)
        .checked_add(GRID_MARGIN * 2)
        .ok_or(OrnamentOverflow::GridBudget)?;
    if w <= 0 || h <= 0 {
        return Ok(0);
    }
    let cols = (w + CELL_PX - 1) / CELL_PX;
    let rows = (h + CELL_PX - 1) / CELL_PX;
    let cells = cols
        .checked_mul(rows)
        .ok_or(OrnamentOverflow::GridBudget)?;
    if cells > MAX_OCCUPANCY_GRID_CELLS as i64 {
        return Err(OrnamentOverflow::GridBudget);
    }
    let bytes = cells
        .checked_mul(CELL_BYTES)
        .ok_or(OrnamentOverflow::GridBudget)?;
    if bytes > MAX_OCCUPANCY_GRID_BYTES as i64 {
        return Err(OrnamentOverflow::GridBudget);
    }
    Ok(bytes as usize)
}

#[derive(Debug)]
pub struct FiligreeTheme {
    elapsed_ms: u64,
    grid_bytes: usize,
}

impl ThemeGenerator for FiligreeTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        let grid_bytes = grid_bytes_for(ctx.outer)?;
        Ok(ResourceRequest {
            bytes: 4_096,
            grid_bytes,
        })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        Ok(Self {
            elapsed_ms: 0,
            grid_bytes: grid_bytes_for(ctx.outer)?,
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
        let grow = (self.elapsed_ms / REFERENCE_QUANTUM_MS).min(20) as i32;
        let rect = Rectangle::from_coords(
            outer.min.x,
            outer.max.y,
            outer.min.x.saturating_add(10 + grow),
            outer.max.y.saturating_add(4),
        );
        let color = Rgba::rgb(170, 122, 82);
        push_rect(outer, ctx.screen, rect, color, out)
    }

    fn is_mature(&self) -> bool {
        self.elapsed_ms >= PLACEHOLDER_MATURE_MS
    }

    fn allocated_bytes(&self) -> usize {
        0
    }

    fn grid_bytes(&self) -> usize {
        self.grid_bytes
    }
}
