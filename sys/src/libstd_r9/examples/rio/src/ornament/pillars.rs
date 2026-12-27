//! Deterministic pixel-art pillars: corner/intermediate columns, two-stage
//! crystallization, Bayer/smooth fades, and stationary-window ledges.

use r9_desktop_config::{OrnamentTheme, PillarFade, PillarLedges, Rgba};
use r9_draw::geom::Rectangle;

use super::math::with_alpha;
use super::raster::push_rect;
use super::{
    MAX_PILLAR_COLUMNS_PER_WINDOW, MAX_QUADS_PER_WINDOW, OrnamentOverflow, OrnamentQuad,
    ResourceRequest, ThemeContext, ThemeGenerator,
};

const MIN_WIDTH: i64 = 36;
const MIN_HEIGHT: i64 = 16;
const COLUMN_MARGIN: i64 = 10;
const COLUMN_SPACING: i64 = 190;
const COLUMN_ROUNDING: i64 = 95;
const INTERIOR_DELAY: f32 = 0.12;
const GROWTH_RATE: f32 = 0.00018;
const ELAPSED_CAP_MS: u64 = 1_000_000;
const FIXED_BYTES: usize = 128;

const STONE_HIGHLIGHT: Rgba = Rgba::rgb(0xEE, 0xEC, 0xE4);
const STONE_LIT: Rgba = Rgba::rgb(0xD8, 0xD4, 0xC8);
const STONE_MID: Rgba = Rgba::rgb(0xBA, 0xB5, 0xA6);
const STONE_FLUTE: Rgba = Rgba::rgb(0x8E, 0x89, 0x7C);
const STONE_SHADOW: Rgba = Rgba::rgb(0x6C, 0x68, 0x5D);

const FLUTE_COLORS: [Rgba; 5] =
    [STONE_HIGHLIGHT, STONE_FLUTE, STONE_LIT, STONE_FLUTE, STONE_SHADOW];

const BAYER_4X4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

#[derive(Clone, Copy, Debug, PartialEq)]
struct ColumnInstance {
    center_x: i32,
    landing_y: i32,
    progress: f32,
    delay: f32,
    delay_offset: f32,
    elapsed_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct ColumnLayout {
    left_x: i64,
    span: i64,
    segments: i64,
    count: usize,
}

#[derive(Debug)]
pub struct PillarsTheme {
    columns: Vec<ColumnInstance>,
    bounds: Option<Rectangle>,
}

impl PillarsTheme {
    fn layout(outer: Rectangle) -> Result<Option<ColumnLayout>, OrnamentOverflow> {
        let outer = outer.canonical();
        let min_x = outer.min.x as i64;
        let max_x = outer.max.x as i64;
        let width = max_x.checked_sub(min_x).ok_or(OrnamentOverflow::CollectionBudget)?;
        if width < MIN_WIDTH {
            return Ok(None);
        }
        let left_x = min_x.checked_add(COLUMN_MARGIN).ok_or(OrnamentOverflow::CollectionBudget)?;
        let right_x = max_x.checked_sub(COLUMN_MARGIN).ok_or(OrnamentOverflow::CollectionBudget)?;
        let span = right_x.checked_sub(left_x).ok_or(OrnamentOverflow::CollectionBudget)?.max(0);
        let segments =
            span.checked_add(COLUMN_ROUNDING).ok_or(OrnamentOverflow::CollectionBudget)?
                / COLUMN_SPACING;
        let segments = segments.max(1);
        let count = segments.checked_add(1).ok_or(OrnamentOverflow::CollectionBudget)?;
        if count <= 0 || count as u64 > MAX_PILLAR_COLUMNS_PER_WINDOW as u64 {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        let top_y = outer.max.y as i64;
        if top_y.checked_add(5).is_none_or(|v| v > i32::MAX as i64) {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        Ok(Some(ColumnLayout { left_x, span, segments, count: count as usize }))
    }

    fn bytes_for(columns: usize) -> Result<usize, OrnamentOverflow> {
        let column_bytes = columns
            .checked_mul(core::mem::size_of::<ColumnInstance>())
            .ok_or(OrnamentOverflow::CollectionBudget)?;
        core::mem::size_of::<Self>()
            .checked_add(column_bytes)
            .and_then(|v| v.checked_add(FIXED_BYTES))
            .ok_or(OrnamentOverflow::CollectionBudget)
    }

    fn resolve_landing_y(
        top_y: i32,
        center_x: i32,
        screen: Rectangle,
        ledges: &[Rectangle],
        mode: PillarLedges,
    ) -> i32 {
        let mut best_y = screen.max.y;
        if mode == PillarLedges::Windows {
            let min_y = top_y as i64 + MIN_HEIGHT;
            let cx = center_x as i64;
            for ledge in ledges {
                let l = ledge.canonical();
                if l.is_empty() {
                    continue;
                }
                if l.min.y as i64 >= min_y
                    && (l.min.y as i64) < best_y as i64
                    && cx - 6 >= l.min.x as i64
                    && cx + 6 <= l.max.x as i64
                {
                    best_y = l.min.y;
                }
            }
        }
        best_y
    }

    fn recompute_bounds(&mut self, top_y: i32) {
        let mut bounds: Option<Rectangle> = None;
        for col in &self.columns {
            if col.landing_y as i64 - (top_y as i64) < MIN_HEIGHT {
                continue;
            }
            let rect = Rectangle::from_coords(
                col.center_x.saturating_sub(8),
                top_y,
                col.center_x.saturating_add(8),
                col.landing_y,
            );
            bounds = Some(match bounds {
                None => rect,
                Some(b) => Rectangle::from_coords(
                    b.min.x.min(rect.min.x),
                    b.min.y.min(rect.min.y),
                    b.max.x.max(rect.max.x),
                    b.max.y.max(rect.max.y),
                ),
            });
        }
        self.bounds = bounds;
    }

    pub fn bounds(&self) -> Option<Rectangle> {
        self.bounds
    }

    fn coord(v: i64) -> Result<i32, OrnamentOverflow> {
        i32::try_from(v).map_err(|_| OrnamentOverflow::CollectionBudget)
    }

    fn rect(x0: i64, y0: i64, x1: i64, y1: i64) -> Result<Rectangle, OrnamentOverflow> {
        Ok(Rectangle::from_coords(
            Self::coord(x0)?,
            Self::coord(y0)?,
            Self::coord(x1)?,
            Self::coord(y1)?,
        ))
    }

    fn emit_faded_rect(
        outer: Rectangle,
        screen: Rectangle,
        rect: Rectangle,
        color: Rgba,
        alpha: f32,
        fade: PillarFade,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let screen = screen.canonical();
        let Some(vis) = rect.canonical().intersect(screen) else {
            return Ok(());
        };
        if alpha >= 0.999 {
            return push_rect(outer, screen, vis, color, out);
        }
        match fade {
            PillarFade::SmoothAlpha => {
                let faded = with_alpha(color, alpha);
                push_rect(outer, screen, vis, faded, out)
            }
            PillarFade::BayerDither => {
                let level = ((alpha.clamp(0.0, 1.0)) * 16.0) as u8;
                // Keep a sparse opaque seed at alpha 0 so creation/reset is visible.
                let level = level.max(1);
                let height = vis.max.y as i64 - vis.min.y as i64;
                if height > MAX_QUADS_PER_WINDOW as i64 {
                    return Err(OrnamentOverflow::QuadBudget);
                }
                for y in vis.min.y..vis.max.y {
                    let row = &BAYER_4X4[(y.rem_euclid(4)) as usize];
                    let mut run_x0: Option<i32> = None;
                    for x in vis.min.x..vis.max.x {
                        let on = level > row[(x.rem_euclid(4)) as usize];
                        match (on, run_x0) {
                            (true, None) => run_x0 = Some(x),
                            (false, Some(x0)) => {
                                let run = Rectangle::from_coords(x0, y, x, y + 1);
                                push_rect(outer, screen, run, color, out)?;
                                run_x0 = None;
                            }
                            _ => {}
                        }
                    }
                    if let Some(x0) = run_x0 {
                        let run = Rectangle::from_coords(x0, y, vis.max.x, y + 1);
                        push_rect(outer, screen, run, color, out)?;
                    }
                }
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_stone_band(
        outer: Rectangle,
        screen: Rectangle,
        rect: Rectangle,
        lit: Rgba,
        right_bevel: Rgba,
        alpha: f32,
        fade: PillarFade,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        if rect.max.x - rect.min.x <= 2 {
            return Self::emit_faded_rect(outer, screen, rect, lit, alpha, fade, out);
        }
        let body = Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x - 2, rect.max.y);
        let bevel = Rectangle::from_coords(rect.max.x - 2, rect.min.y, rect.max.x, rect.max.y);
        Self::emit_faded_rect(outer, screen, body, lit, alpha, fade, out)?;
        Self::emit_faded_rect(outer, screen, bevel, right_bevel, alpha, fade, out)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_column(
        outer: Rectangle,
        screen: Rectangle,
        top_y: i64,
        col: &ColumnInstance,
        fade: PillarFade,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let bot_y = col.landing_y as i64;
        if bot_y - top_y < MIN_HEIGHT {
            return Ok(());
        }
        let cap_alpha = (col.progress / 0.40).clamp(0.0, 1.0);
        let shaft_alpha = ((col.progress - 0.25) / 0.75).clamp(0.0, 1.0);
        let cx = col.center_x as i64;

        let abacus = Self::rect(cx - 7, top_y, cx + 7, top_y + 2)?;
        Self::emit_stone_band(
            outer,
            screen,
            abacus,
            STONE_LIT,
            STONE_SHADOW,
            cap_alpha,
            fade,
            out,
        )?;
        let echinus = Self::rect(cx - 6, top_y + 2, cx + 6, top_y + 4)?;
        Self::emit_stone_band(
            outer,
            screen,
            echinus,
            STONE_MID,
            STONE_SHADOW,
            cap_alpha,
            fade,
            out,
        )?;
        let necking = Self::rect(cx - 5, top_y + 4, cx + 5, top_y + 5)?;
        Self::emit_stone_band(
            outer,
            screen,
            necking,
            STONE_SHADOW,
            STONE_SHADOW,
            cap_alpha,
            fade,
            out,
        )?;

        let torus = Self::rect(cx - 6, bot_y - 5, cx + 6, bot_y - 3)?;
        Self::emit_stone_band(outer, screen, torus, STONE_LIT, STONE_SHADOW, cap_alpha, fade, out)?;
        let plinth = Self::rect(cx - 7, bot_y - 3, cx + 7, bot_y)?;
        Self::emit_stone_band(
            outer,
            screen,
            plinth,
            STONE_MID,
            STONE_SHADOW,
            cap_alpha,
            fade,
            out,
        )?;

        let shaft_top = top_y + 5;
        let shaft_bot = bot_y - 5;
        if shaft_alpha > 0.0 && shaft_bot > shaft_top {
            for (idx, &color) in FLUTE_COLORS.iter().enumerate() {
                let fx0 = cx - 5 + idx as i64 * 2;
                let strip = Self::rect(fx0, shaft_top, fx0 + 2, shaft_bot)?;
                Self::emit_faded_rect(outer, screen, strip, color, shaft_alpha, fade, out)?;
            }
        }
        Ok(())
    }
}

impl ThemeGenerator for PillarsTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        let columns = Self::layout(ctx.outer)?.map_or(0, |l| l.count);
        Ok(ResourceRequest { bytes: Self::bytes_for(columns)?, grid_bytes: 0 })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        let outer = ctx.outer.canonical();
        let screen = ctx.screen.canonical();
        let layout = Self::layout(outer)?;
        let count = layout.map_or(0, |l| l.count);
        let mut columns: Vec<ColumnInstance> = Vec::new();
        columns.try_reserve_exact(count).map_err(|_| OrnamentOverflow::CollectionBudget)?;
        if let Some(layout) = layout {
            let top_y = outer.max.y;
            for i in 0..=layout.segments {
                let cx = layout.left_x
                    + layout.span.checked_mul(i).ok_or(OrnamentOverflow::CollectionBudget)?
                        / layout.segments;
                let center_x = Self::coord(cx)?;
                let landing_y =
                    Self::resolve_landing_y(top_y, center_x, screen, ctx.ledges, ctx.pillar_ledges);
                if landing_y as i64 - (top_y as i64) < MIN_HEIGHT {
                    continue;
                }
                let is_corner = i == 0 || i == layout.segments;
                let delay = if is_corner { 0.0 } else { INTERIOR_DELAY };
                columns.push(ColumnInstance {
                    center_x,
                    landing_y,
                    progress: 0.0,
                    delay,
                    delay_offset: delay,
                    elapsed_ms: 0,
                });
            }
        }
        let mut theme = Self { columns, bounds: None };
        theme.recompute_bounds(outer.max.y);
        Ok(theme)
    }

    fn advance(&mut self, dt_ms: u64, _ctx: &ThemeContext<'_>) -> Result<(), OrnamentOverflow> {
        if self.is_mature() {
            return Ok(());
        }
        for col in &mut self.columns {
            col.elapsed_ms = col.elapsed_ms.saturating_add(dt_ms).min(ELAPSED_CAP_MS);
            let units = (col.elapsed_ms as f32) * GROWTH_RATE;
            if units < col.delay_offset {
                col.delay = col.delay_offset - units;
                col.progress = 0.0;
            } else {
                col.delay = 0.0;
                col.progress = (units - col.delay_offset).min(1.0);
            }
        }
        Ok(())
    }

    fn sync_environment(&mut self, ctx: &ThemeContext<'_>) -> Result<bool, OrnamentOverflow> {
        let screen = ctx.screen.canonical();
        let top_y = ctx.outer.canonical().max.y;
        let mut changed = false;
        for col in &mut self.columns {
            let next_y =
                Self::resolve_landing_y(top_y, col.center_x, screen, ctx.ledges, ctx.pillar_ledges);
            if next_y != col.landing_y {
                col.landing_y = next_y;
                col.progress = 0.0;
                col.elapsed_ms = 0;
                col.delay_offset = col.delay;
                changed = true;
            }
        }
        if changed {
            self.recompute_bounds(top_y);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let outer = ctx.outer.canonical();
        let screen = ctx.screen.canonical();
        let top_y = outer.max.y as i64;
        for col in &self.columns {
            Self::emit_column(outer, screen, top_y, col, ctx.pillar_fade, out)?;
        }
        Ok(())
    }

    fn is_mature(&self) -> bool {
        self.columns.iter().all(|col| col.delay <= 0.0 && col.progress >= 1.0)
    }

    fn has_eligible_sway(&self) -> bool {
        false
    }

    fn allocated_bytes(&self) -> usize {
        core::mem::size_of::<Self>()
            .saturating_add(
                self.columns.capacity().saturating_mul(core::mem::size_of::<ColumnInstance>()),
            )
            .saturating_add(FIXED_BYTES)
    }
}
