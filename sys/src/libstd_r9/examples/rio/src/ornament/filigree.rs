//! Deterministic clothoid (Euler-spiral) filigree theme inspired by the
//! reference prototype: six border-tangent primary stems, counter-curling buds,
//! exterior occupancy-grid collision, and elapsed-time quantum growth.

use core::f32::consts::{FRAC_PI_2, PI, TAU};
use core::mem::size_of;

use r9_desktop_config::{OrnamentTheme, Rgba};
use r9_draw::geom::Rectangle;

use super::math::{REFERENCE_QUANTUM_MS, Rng64, Vec2, floor_i32, sin_cos_f32, sin_f32};
use super::raster::push_tapered_path;
use super::{
    MAX_CATCH_UP_MS, MAX_FILIGREE_TENDRILS, MAX_OCCUPANCY_GRID_BYTES, MAX_OCCUPANCY_GRID_CELLS,
    MAX_PATH_POINTS_PER_STROKE, MAX_POINTS_PER_WINDOW, MAX_PROCEDURAL_QUANTA_PER_TICK,
    OrnamentOverflow, OrnamentQuad, ResourceRequest, ThemeContext, ThemeGenerator,
};

const SALT: u64 = 0x4649_4C49_4752;
const MARGIN: i64 = 64;
const CELL_PX: i64 = 3;
const STEP_DS: f32 = 1.5;
const PRIMARY_MIN_STEPS: i32 = 48;
const PRIMARY_MAX_STEPS: i32 = 68;
const MAX_TENDRIL_STEPS: usize = PRIMARY_MAX_STEPS as usize;
const POINTS_CAPACITY_BUDGET: usize = MAX_FILIGREE_TENDRILS * MAX_TENDRIL_STEPS;
const WIDTH_SCRATCH_CAPACITY: usize = MAX_TENDRIL_STEPS;
const MIN_WINDOW_SPAN: i64 = 24;
const TURN_LIMIT: f32 = TAU * 1.45;

const SCROLL_PRIMARY: Rgba = Rgba {
    r: 0x2C,
    g: 0x35,
    b: 0x3E,
    a: 0xE6,
};
const SCROLL_FILIGREE: Rgba = Rgba {
    r: 0x4E,
    g: 0x5D,
    b: 0x6C,
    a: 0xCC,
};
const FINIAL_ACCENT: Rgba = Rgba {
    r: 0x7A,
    g: 0x64,
    b: 0x3E,
    a: 0xD8,
};

const _: () = assert!(MAX_TENDRIL_STEPS <= MAX_PATH_POINTS_PER_STROKE);
const _: () = assert!(POINTS_CAPACITY_BUDGET <= MAX_POINTS_PER_WINDOW);

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct GridCell {
    owner_id: u16,
    step_idx: u16,
}

#[derive(Debug)]
struct ClothoidTendril {
    id: u16,
    parent_id: u16,
    depth: u8,
    points: Vec<Vec2>,
    theta: f32,
    kappa: f32,
    sigma: f32,
    turn_accum: f32,
    next_bud_turn: f32,
    max_steps: usize,
    base_width: f32,
    finial_steps_left: Option<u8>,
    finished: bool,
}

#[derive(Copy, Clone, Debug)]
struct BudSeed {
    spine_pt: Vec2,
    theta: f32,
    sigma: f32,
    depth: u8,
    parent_id: u16,
    parent_steps: usize,
    parent_width: f32,
}

#[derive(Copy, Clone, Debug)]
struct GridSpec {
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
    grid_w: usize,
    grid_h: usize,
    cells: usize,
    grid_bytes: usize,
}

fn checked_grid_spec(outer: Rectangle) -> Result<GridSpec, OrnamentOverflow> {
    let outer = outer.canonical();
    let min_x = (outer.min.x as i64)
        .checked_sub(MARGIN)
        .ok_or(OrnamentOverflow::GridBudget)?;
    let min_y = (outer.min.y as i64)
        .checked_sub(MARGIN)
        .ok_or(OrnamentOverflow::GridBudget)?;
    let max_x = (outer.max.x as i64)
        .checked_add(MARGIN)
        .ok_or(OrnamentOverflow::GridBudget)?;
    let max_y = (outer.max.y as i64)
        .checked_add(MARGIN)
        .ok_or(OrnamentOverflow::GridBudget)?;
    let width = max_x
        .checked_sub(min_x)
        .ok_or(OrnamentOverflow::GridBudget)?;
    let height = max_y
        .checked_sub(min_y)
        .ok_or(OrnamentOverflow::GridBudget)?;
    if width <= 0 || height <= 0 {
        return Err(OrnamentOverflow::InvalidGeometry);
    }
    let grid_w_i = width
        .checked_add(CELL_PX - 1)
        .ok_or(OrnamentOverflow::GridBudget)?
        / CELL_PX;
    let grid_h_i = height
        .checked_add(CELL_PX - 1)
        .ok_or(OrnamentOverflow::GridBudget)?
        / CELL_PX;
    let grid_w_i = grid_w_i.max(1);
    let grid_h_i = grid_h_i.max(1);
    let cells_i = grid_w_i
        .checked_mul(grid_h_i)
        .ok_or(OrnamentOverflow::GridBudget)?;
    if cells_i <= 0 || cells_i > MAX_OCCUPANCY_GRID_CELLS as i64 {
        return Err(OrnamentOverflow::GridBudget);
    }
    let cell_bytes = size_of::<GridCell>() as i64;
    let bytes_i = cells_i
        .checked_mul(cell_bytes)
        .ok_or(OrnamentOverflow::GridBudget)?;
    if bytes_i <= 0 || bytes_i > MAX_OCCUPANCY_GRID_BYTES as i64 {
        return Err(OrnamentOverflow::GridBudget);
    }
    Ok(GridSpec {
        min_x,
        min_y,
        max_x,
        max_y,
        grid_w: usize::try_from(grid_w_i).map_err(|_| OrnamentOverflow::GridBudget)?,
        grid_h: usize::try_from(grid_h_i).map_err(|_| OrnamentOverflow::GridBudget)?,
        cells: usize::try_from(cells_i).map_err(|_| OrnamentOverflow::GridBudget)?,
        grid_bytes: usize::try_from(bytes_i).map_err(|_| OrnamentOverflow::GridBudget)?,
    })
}

fn request_overhead() -> Result<usize, OrnamentOverflow> {
    let fixed = size_of::<FiligreeTheme>();
    let tendrils = MAX_FILIGREE_TENDRILS
        .checked_mul(size_of::<ClothoidTendril>())
        .ok_or(OrnamentOverflow::CollectionBudget)?;
    let points = POINTS_CAPACITY_BUDGET
        .checked_mul(size_of::<Vec2>())
        .ok_or(OrnamentOverflow::CollectionBudget)?;
    let scratch = WIDTH_SCRATCH_CAPACITY
        .checked_mul(size_of::<f32>())
        .ok_or(OrnamentOverflow::CollectionBudget)?;
    fixed
        .checked_add(tendrils)
        .and_then(|v| v.checked_add(points))
        .and_then(|v| v.checked_add(scratch))
        .ok_or(OrnamentOverflow::CollectionBudget)
}

fn checked_add_bytes(total: usize, bytes: Option<usize>) -> usize {
    bytes
        .and_then(|b| total.checked_add(b))
        .unwrap_or(usize::MAX)
}

fn stroke_width_at(u: f32, base_width: f32) -> f32 {
    let swell = sin_f32(PI * u);
    ((0.35 + 0.85 * swell) * base_width * (1.0 - 0.35 * u)).max(0.45)
}

#[derive(Debug)]
pub struct FiligreeTheme {
    rng: Rng64,
    tendrils: Vec<ClothoidTendril>,
    grid: Vec<GridCell>,
    widths: Vec<f32>,
    grid_min_x: i64,
    grid_min_y: i64,
    bounds_w: u32,
    bounds_h: u32,
    grid_w: u32,
    grid_h: u32,
    grid_bytes: u32,
    points_capacity: u16,
    remainder_ms: u8,
    mature: bool,
}

impl FiligreeTheme {
    /// Number of live tendrils, including spawned buds.
    pub fn tendril_count(&self) -> usize {
        self.tendrils.len()
    }

    /// Total stored path points across all tendrils.
    pub fn point_count(&self) -> usize {
        self.tendrils.iter().map(|t| t.points.len()).sum()
    }

    /// Longest stored tendril path in points.
    pub fn max_stroke_points(&self) -> usize {
        self.tendrils.iter().map(|t| t.points.len()).max().unwrap_or(0)
    }

    /// True when all stored curve state is finite with positive widths.
    pub fn state_is_finite(&self) -> bool {
        self.tendrils.iter().all(|t| {
            t.theta.is_finite()
                && t.kappa.is_finite()
                && t.sigma.is_finite()
                && t.turn_accum.is_finite()
                && t.next_bud_turn.is_finite()
                && t.base_width.is_finite()
                && t.base_width > 0.0
                && t.points.iter().all(|p| p.x.is_finite() && p.y.is_finite())
        })
    }

    fn seed_border_stems(&mut self, outer: Rectangle) -> Result<(), OrnamentOverflow> {
        let w = (outer.max.x as i64 - outer.min.x as i64) as f32;
        let h = (outer.max.y as i64 - outer.min.y as i64) as f32;
        // Peel anchors clear the 2px guard plus the 3x3 interior neighborhood.
        let peel = 5.0f32;
        let anchors = [
            (
                Vec2::new(outer.min.x as f32 + w * 0.22, outer.min.y as f32 - peel),
                0.0,
                Vec2::new(0.0, -1.0),
            ),
            (
                Vec2::new(outer.min.x as f32 + w * 0.78, outer.min.y as f32 - peel),
                PI,
                Vec2::new(0.0, -1.0),
            ),
            (
                Vec2::new(outer.min.x as f32 + w * 0.28, outer.max.y as f32 + peel),
                PI,
                Vec2::new(0.0, 1.0),
            ),
            (
                Vec2::new(outer.min.x as f32 + w * 0.72, outer.max.y as f32 + peel),
                0.0,
                Vec2::new(0.0, 1.0),
            ),
            (
                Vec2::new(outer.min.x as f32 - peel, outer.min.y as f32 + h * 0.35),
                FRAC_PI_2,
                Vec2::new(-1.0, 0.0),
            ),
            (
                Vec2::new(outer.max.x as f32 + peel, outer.min.y as f32 + h * 0.65),
                -FRAC_PI_2,
                Vec2::new(1.0, 0.0),
            ),
        ];

        for (pos, theta0, n_out) in anchors {
            let (ty, tx) = sin_cos_f32(theta0);
            let turn_sign = if tx * n_out.y - ty * n_out.x >= 0.0 {
                1.0
            } else {
                -1.0
            };
            let sigma_mag = 0.0014 + self.rng.next_f32() * 0.0006;
            let id = u16::try_from(self.tendrils.len() + 1)
                .map_err(|_| OrnamentOverflow::CollectionBudget)?;
            if self.tendrils.len() >= MAX_FILIGREE_TENDRILS
                || self.tendrils.len() >= self.tendrils.capacity()
            {
                return Err(OrnamentOverflow::CollectionBudget);
            }
            let next_bud_turn = 1.35 + self.rng.next_f32() * 0.35;
            let max_steps = self.rng.range_i32(PRIMARY_MIN_STEPS, PRIMARY_MAX_STEPS) as usize;
            if !(2..=MAX_TENDRIL_STEPS).contains(&max_steps) {
                return Err(OrnamentOverflow::PointBudget);
            }
            let new_points_cap = (self.points_capacity as usize)
                .checked_add(max_steps)
                .ok_or(OrnamentOverflow::PointBudget)?;
            if new_points_cap > MAX_POINTS_PER_WINDOW || new_points_cap > POINTS_CAPACITY_BUDGET {
                return Err(OrnamentOverflow::PointBudget);
            }
            let mut points = Vec::new();
            points
                .try_reserve_exact(max_steps)
                .map_err(|_| OrnamentOverflow::CollectionBudget)?;
            if points.capacity() != max_steps {
                return Err(OrnamentOverflow::CollectionBudget);
            }
            points.push(pos);
            self.stamp_grid(pos, id, 0);
            self.tendrils.push(ClothoidTendril {
                id,
                parent_id: 0,
                depth: 0,
                points,
                theta: theta0,
                kappa: turn_sign * 0.004,
                sigma: turn_sign * sigma_mag,
                turn_accum: 0.0,
                next_bud_turn,
                max_steps,
                base_width: 2.1,
                finial_steps_left: None,
                finished: false,
            });
            self.points_capacity =
                u16::try_from(new_points_cap).map_err(|_| OrnamentOverflow::PointBudget)?;
        }
        Ok(())
    }

    fn spawn_bud(
        &mut self,
        seed: BudSeed,
    ) -> Result<(), OrnamentOverflow> {
        if self.tendrils.len() >= MAX_FILIGREE_TENDRILS {
            return Ok(());
        }
        if self.tendrils.len() >= self.tendrils.capacity() {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        let (sin_t, cos_t) = sin_cos_f32(seed.theta);
        let turn_sign = if seed.sigma >= 0.0 { 1.0 } else { -1.0 };
        let out_nx = -turn_sign * (-sin_t);
        let out_ny = -turn_sign * cos_t;
        let bud_origin = Vec2::new(
            seed.spine_pt.x + out_nx * 1.4,
            seed.spine_pt.y + out_ny * 1.4,
        );
        let bud_id = u16::try_from(self.tendrils.len() + 1)
            .map_err(|_| OrnamentOverflow::CollectionBudget)?;
        let child_depth = seed.depth.saturating_add(1);
        let child_max_steps = (seed.parent_steps * 2) / 3;
        if !(2..=MAX_TENDRIL_STEPS).contains(&child_max_steps) {
            return Err(OrnamentOverflow::PointBudget);
        }
        let new_points_cap = (self.points_capacity as usize)
            .checked_add(child_max_steps)
            .ok_or(OrnamentOverflow::PointBudget)?;
        if new_points_cap > MAX_POINTS_PER_WINDOW || new_points_cap > POINTS_CAPACITY_BUDGET {
            return Err(OrnamentOverflow::PointBudget);
        }
        let mut points = Vec::new();
        points
            .try_reserve_exact(child_max_steps)
            .map_err(|_| OrnamentOverflow::CollectionBudget)?;
        if points.capacity() != child_max_steps {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        points.push(bud_origin);
        let child_sigma = -seed.sigma * (1.28 + self.rng.next_f32() * 0.25);
        self.tendrils.push(ClothoidTendril {
            id: bud_id,
            parent_id: seed.parent_id,
            depth: child_depth,
            points,
            theta: seed.theta,
            kappa: -turn_sign * 0.005,
            sigma: child_sigma,
            turn_accum: 0.0,
            next_bud_turn: 1.45,
            max_steps: child_max_steps,
            base_width: (seed.parent_width * 0.72).max(0.95),
            finial_steps_left: None,
            finished: false,
        });
        self.points_capacity =
            u16::try_from(new_points_cap).map_err(|_| OrnamentOverflow::PointBudget)?;
        Ok(())
    }

    fn step(&mut self, ctx: &ThemeContext<'_>) -> Result<bool, OrnamentOverflow> {
        if self.mature {
            return Ok(false);
        }
        let mut any_advanced = false;
        let current_count = self.tendrils.len();

        for idx in 0..current_count {
            if self.tendrils[idx].finished {
                continue;
            }
            any_advanced = true;

            let (next_pt, next_theta, next_kappa, dtheta_abs, step_idx, id, parent_id) = {
                let t = &self.tendrils[idx];
                let last = t
                    .points
                    .last()
                    .copied()
                    .ok_or(OrnamentOverflow::PointBudget)?;
                let ds = STEP_DS;
                let mid_theta =
                    t.theta + t.kappa * (0.5 * ds) + 0.5 * t.sigma * (0.25 * ds * ds);
                let (sin_m, cos_m) = sin_cos_f32(mid_theta);
                let candidate = Vec2::new(last.x + cos_m * ds, last.y + sin_m * ds);
                let dtheta = t.kappa * ds + 0.5 * t.sigma * ds * ds;
                let next_theta = t.theta + dtheta;
                let next_kappa = t.kappa + t.sigma * ds;
                let step_idx = u16::try_from(t.points.len())
                    .map_err(|_| OrnamentOverflow::PointBudget)?;
                (
                    candidate,
                    next_theta,
                    next_kappa,
                    dtheta.abs(),
                    step_idx,
                    t.id,
                    t.parent_id,
                )
            };

            if !next_pt.x.is_finite()
                || !next_pt.y.is_finite()
                || !next_theta.is_finite()
                || !next_kappa.is_finite()
            {
                self.tendrils[idx].finished = true;
                continue;
            }

            if self.hits_obstacle(next_pt, id, parent_id, step_idx, ctx) {
                let t = &mut self.tendrils[idx];
                match t.finial_steps_left {
                    None if t.points.len() >= 8 => {
                        t.sigma *= 2.6;
                        t.kappa *= 1.45;
                        t.finial_steps_left = Some(3);
                    }
                    _ => {
                        t.finished = true;
                    }
                }
                continue;
            }

            let can_push = {
                let t = &self.tendrils[idx];
                t.points.len() < t.max_steps && t.points.len() < t.points.capacity()
            };
            if !can_push {
                self.tendrils[idx].finished = true;
                continue;
            }
            self.stamp_grid(next_pt, id, step_idx);

            let can_bud = self.tendrils.len() < MAX_FILIGREE_TENDRILS
                && self.tendrils.len() < self.tendrils.capacity();
            let mut bud_seed: Option<BudSeed> = None;
            {
                let t = &mut self.tendrils[idx];
                t.points.push(next_pt);
                t.theta = next_theta;
                t.kappa = next_kappa;
                t.turn_accum += dtheta_abs;

                let mut done = false;
                if let Some(rem) = t.finial_steps_left {
                    if rem <= 1 {
                        t.finished = true;
                        done = true;
                    } else {
                        t.finial_steps_left = Some(rem - 1);
                    }
                }
                if !done && (t.points.len() >= t.max_steps || t.turn_accum >= TURN_LIMIT) {
                    t.finished = true;
                    done = true;
                }
                if !done
                    && can_bud
                    && t.depth < 2
                    && t.finial_steps_left.is_none()
                    && t.turn_accum >= t.next_bud_turn
                {
                    t.next_bud_turn += 1.65;
                    bud_seed = Some(BudSeed {
                        spine_pt: next_pt,
                        theta: t.theta,
                        sigma: t.sigma,
                        depth: t.depth,
                        parent_id: t.id,
                        parent_steps: t.max_steps,
                        parent_width: t.base_width,
                    });
                }
            }
            if let Some(seed) = bud_seed {
                self.spawn_bud(seed)?;
            }
        }

        for idx in current_count..self.tendrils.len() {
            let (owner_id, origin) = {
                let t = &self.tendrils[idx];
                let Some(&p0) = t.points.first() else {
                    continue;
                };
                (t.id, p0)
            };
            self.stamp_grid(origin, owner_id, 0);
        }

        if !any_advanced || self.tendrils.iter().all(|t| t.finished) {
            self.mature = true;
        }
        Ok(any_advanced)
    }

    fn hits_obstacle(
        &self,
        pt: Vec2,
        id: u16,
        parent_id: u16,
        step_idx: u16,
        ctx: &ThemeContext<'_>,
    ) -> bool {
        let px = floor_i32(pt.x) as i64;
        let py = floor_i32(pt.y) as i64;

        let Some(bx0) = self.grid_min_x.checked_add(2) else {
            return true;
        };
        let Some(by0) = self.grid_min_y.checked_add(2) else {
            return true;
        };
        let Some(bounds_max_x) = self
            .grid_min_x
            .checked_add(self.bounds_w as i64)
        else {
            return true;
        };
        let Some(bounds_max_y) = self
            .grid_min_y
            .checked_add(self.bounds_h as i64)
        else {
            return true;
        };
        let Some(bx1) = bounds_max_x.checked_sub(2) else {
            return true;
        };
        let Some(by1) = bounds_max_y.checked_sub(2) else {
            return true;
        };
        if px < bx0 || px >= bx1 || py < by0 || py >= by1 {
            return true;
        }

        let outer = ctx.outer.canonical();
        let (gx0, gy0, gx1, gy1) = if step_idx <= 4 {
            (
                outer.min.x as i64,
                outer.min.y as i64,
                outer.max.x as i64,
                outer.max.y as i64,
            )
        } else {
            let Some(x0) = (outer.min.x as i64).checked_sub(2) else {
                return true;
            };
            let Some(y0) = (outer.min.y as i64).checked_sub(2) else {
                return true;
            };
            let Some(x1) = (outer.max.x as i64).checked_add(2) else {
                return true;
            };
            let Some(y1) = (outer.max.y as i64).checked_add(2) else {
                return true;
            };
            (x0, y0, x1, y1)
        };
        if px >= gx0 && px < gx1 && py >= gy0 && py < gy1 {
            return true;
        }

        let screen = ctx.screen.canonical();
        if screen.is_empty()
            || px < screen.min.x as i64
            || px >= screen.max.x as i64
            || py < screen.min.y as i64
            || py >= screen.max.y as i64
        {
            return true;
        }

        let Some(rel_x) = px.checked_sub(self.grid_min_x) else {
            return true;
        };
        let Some(rel_y) = py.checked_sub(self.grid_min_y) else {
            return true;
        };
        if rel_x < 0 || rel_y < 0 {
            return true;
        }
        let gx_i = rel_x / CELL_PX;
        let gy_i = rel_y / CELL_PX;
        let (Ok(gx), Ok(gy)) = (usize::try_from(gx_i), usize::try_from(gy_i)) else {
            return true;
        };
        let grid_w = self.grid_w as usize;
        let grid_h = self.grid_h as usize;
        if grid_w == 0 || grid_h == 0 || gx >= grid_w || gy >= grid_h {
            return true;
        }

        let x0 = gx.saturating_sub(1);
        let x1 = gx.saturating_add(1).min(grid_w - 1);
        let y0 = gy.saturating_sub(1);
        let y1 = gy.saturating_add(1).min(grid_h - 1);
        for cy in y0..=y1 {
            let Some(row) = cy.checked_mul(grid_w) else {
                return true;
            };
            for cx in x0..=x1 {
                let Some(idx) = row.checked_add(cx) else {
                    return true;
                };
                let Some(cell) = self.grid.get(idx) else {
                    return true;
                };
                if cell.owner_id == 0 {
                    continue;
                }
                if cell.owner_id == u16::MAX {
                    if step_idx > 4 {
                        return true;
                    }
                    continue;
                }
                if cell.owner_id == id && step_idx.saturating_sub(cell.step_idx) <= 7 {
                    continue;
                }
                if cell.owner_id == parent_id && step_idx <= 6 {
                    continue;
                }
                return true;
            }
        }
        false
    }

    fn stamp_grid(&mut self, pt: Vec2, owner_id: u16, step_idx: u16) {
        let px = floor_i32(pt.x) as i64;
        let py = floor_i32(pt.y) as i64;
        let Some(rel_x) = px.checked_sub(self.grid_min_x) else {
            return;
        };
        let Some(rel_y) = py.checked_sub(self.grid_min_y) else {
            return;
        };
        if rel_x < 0 || rel_y < 0 {
            return;
        }
        let gx_i = rel_x / CELL_PX;
        let gy_i = rel_y / CELL_PX;
        let (Ok(gx), Ok(gy)) = (usize::try_from(gx_i), usize::try_from(gy_i)) else {
            return;
        };
        let grid_w = self.grid_w as usize;
        let grid_h = self.grid_h as usize;
        if gx >= grid_w || gy >= grid_h {
            return;
        }
        let Some(idx) = gy.checked_mul(grid_w).and_then(|row| row.checked_add(gx)) else {
            return;
        };
        let Some(cell) = self.grid.get_mut(idx) else {
            return;
        };
        if cell.owner_id == 0 {
            *cell = GridCell { owner_id, step_idx };
        }
    }

    fn emit_inner(
        &mut self,
        outer: Rectangle,
        screen: Rectangle,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let Self {
            tendrils, widths, ..
        } = self;
        for t in tendrils.iter() {
            let color = match t.depth {
                0 => SCROLL_PRIMARY,
                1 => SCROLL_FILIGREE,
                _ => FINIAL_ACCENT,
            };
            let Some(&first) = t.points.first() else {
                continue;
            };
            if t.points.len() == 1 {
                let w = stroke_width_at(0.0, t.base_width);
                if !first.x.is_finite() || !first.y.is_finite() || !w.is_finite() {
                    return Err(OrnamentOverflow::InvalidGeometry);
                }
                let pts = [first, first];
                let stub_widths = [w, w];
                push_tapered_path(outer, screen, &pts, &stub_widths, color, out)?;
                continue;
            }
            if t.points.len() > widths.capacity() || t.points.len() > MAX_PATH_POINTS_PER_STROKE {
                return Err(OrnamentOverflow::PointBudget);
            }
            widths.clear();
            let n = (t.points.len() - 1) as f32;
            for i in 0..t.points.len() {
                if widths.len() >= widths.capacity() {
                    return Err(OrnamentOverflow::PointBudget);
                }
                let u = (i as f32) / n;
                let w = stroke_width_at(u, t.base_width);
                if !w.is_finite() {
                    return Err(OrnamentOverflow::InvalidGeometry);
                }
                widths.push(w);
            }
            push_tapered_path(outer, screen, &t.points, widths, color, out)?;
        }
        Ok(())
    }
}

impl ThemeGenerator for FiligreeTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        let spec = checked_grid_spec(ctx.outer)?;
        let overhead = request_overhead()?;
        let bytes = spec
            .grid_bytes
            .checked_add(overhead)
            .ok_or(OrnamentOverflow::CollectionBudget)?;
        Ok(ResourceRequest {
            bytes,
            grid_bytes: spec.grid_bytes,
        })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        let outer = ctx.outer.canonical();
        let spec = checked_grid_spec(outer)?;
        let overhead = request_overhead()?;
        let request_bytes = spec
            .grid_bytes
            .checked_add(overhead)
            .ok_or(OrnamentOverflow::CollectionBudget)?;

        let mut grid: Vec<GridCell> = Vec::new();
        grid.try_reserve_exact(spec.cells)
            .map_err(|_| OrnamentOverflow::GridBudget)?;
        let actual_grid_bytes = grid
            .capacity()
            .checked_mul(size_of::<GridCell>())
            .ok_or(OrnamentOverflow::GridBudget)?;
        if actual_grid_bytes != spec.grid_bytes {
            return Err(OrnamentOverflow::GridBudget);
        }
        grid.resize(spec.cells, GridCell::default());
        let outer_min_x = outer.min.x as i64;
        let outer_min_y = outer.min.y as i64;
        let outer_max_x = outer.max.x as i64;
        let outer_max_y = outer.max.y as i64;
        for gy in 0..spec.grid_h {
            let Some(py) = (gy as i64)
                .checked_mul(CELL_PX)
                .and_then(|v| v.checked_add(spec.min_y))
                .and_then(|v| v.checked_add(1))
            else {
                return Err(OrnamentOverflow::GridBudget);
            };
            let Some(row_idx) = gy.checked_mul(spec.grid_w) else {
                return Err(OrnamentOverflow::GridBudget);
            };
            for gx in 0..spec.grid_w {
                let Some(px) = (gx as i64)
                    .checked_mul(CELL_PX)
                    .and_then(|v| v.checked_add(spec.min_x))
                    .and_then(|v| v.checked_add(1))
                else {
                    return Err(OrnamentOverflow::GridBudget);
                };
                if px >= outer_min_x
                    && px < outer_max_x
                    && py >= outer_min_y
                    && py < outer_max_y
                {
                    let Some(idx) = row_idx.checked_add(gx) else {
                        return Err(OrnamentOverflow::GridBudget);
                    };
                    let Some(cell) = grid.get_mut(idx) else {
                        return Err(OrnamentOverflow::GridBudget);
                    };
                    cell.owner_id = u16::MAX;
                }
            }
        }

        let mut widths: Vec<f32> = Vec::new();
        widths
            .try_reserve_exact(WIDTH_SCRATCH_CAPACITY)
            .map_err(|_| OrnamentOverflow::CollectionBudget)?;
        if widths.capacity() != WIDTH_SCRATCH_CAPACITY {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        let mut tendrils: Vec<ClothoidTendril> = Vec::new();
        tendrils
            .try_reserve_exact(MAX_FILIGREE_TENDRILS)
            .map_err(|_| OrnamentOverflow::CollectionBudget)?;
        if tendrils.capacity() != MAX_FILIGREE_TENDRILS {
            return Err(OrnamentOverflow::CollectionBudget);
        }

        let span_w = (outer.max.x as i64)
            .checked_sub(outer.min.x as i64)
            .ok_or(OrnamentOverflow::InvalidGeometry)?;
        let span_h = (outer.max.y as i64)
            .checked_sub(outer.min.y as i64)
            .ok_or(OrnamentOverflow::InvalidGeometry)?;
        let mature = span_w < MIN_WINDOW_SPAN || span_h < MIN_WINDOW_SPAN;

        let mut theme = Self {
            rng: Rng64::seeded(ctx.id, outer, SALT),
            tendrils,
            grid,
            widths,
            grid_min_x: spec.min_x,
            grid_min_y: spec.min_y,
            bounds_w: u32::try_from(spec.max_x - spec.min_x)
                .map_err(|_| OrnamentOverflow::GridBudget)?,
            bounds_h: u32::try_from(spec.max_y - spec.min_y)
                .map_err(|_| OrnamentOverflow::GridBudget)?,
            grid_w: u32::try_from(spec.grid_w)
                .map_err(|_| OrnamentOverflow::GridBudget)?,
            grid_h: u32::try_from(spec.grid_h)
                .map_err(|_| OrnamentOverflow::GridBudget)?,
            grid_bytes: u32::try_from(spec.grid_bytes)
                .map_err(|_| OrnamentOverflow::GridBudget)?,
            points_capacity: 0,
            remainder_ms: 0,
            mature,
        };
        if !mature {
            theme.seed_border_stems(outer)?;
        }
        if theme.allocated_bytes() > request_bytes {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        Ok(theme)
    }

    fn advance(&mut self, dt_ms: u64, ctx: &ThemeContext<'_>) -> Result<(), OrnamentOverflow> {
        if self.mature {
            return Ok(());
        }
        let clamped = dt_ms.min(MAX_CATCH_UP_MS);
        let total = (self.remainder_ms as u64).saturating_add(clamped);
        let quanta_total = total / REFERENCE_QUANTUM_MS;
        self.remainder_ms = (total % REFERENCE_QUANTUM_MS) as u8;
        let quanta = quanta_total.min(MAX_PROCEDURAL_QUANTA_PER_TICK as u64);
        for _ in 0..quanta {
            if self.mature {
                break;
            }
            let advanced = self.step(ctx)?;
            if !advanced {
                if !self.mature && self.tendrils.iter().all(|t| t.finished) {
                    self.mature = true;
                }
                break;
            }
        }
        Ok(())
    }

    fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let outer = ctx.outer.canonical();
        let screen = ctx.screen.canonical();
        if screen.is_empty() || self.tendrils.is_empty() {
            return Ok(());
        }
        let bounds_max_x = self.grid_min_x + self.bounds_w as i64;
        let bounds_max_y = self.grid_min_y + self.bounds_h as i64;
        if bounds_max_x <= screen.min.x as i64
            || self.grid_min_x >= screen.max.x as i64
            || bounds_max_y <= screen.min.y as i64
            || self.grid_min_y >= screen.max.y as i64
        {
            return Ok(());
        }
        let start_len = out.len();
        let result = self.emit_inner(outer, screen, out);
        if result.is_err() {
            out.truncate(start_len);
        }
        result
    }

    fn is_mature(&self) -> bool {
        self.mature
    }

    fn has_eligible_sway(&self) -> bool {
        false
    }

    fn allocated_bytes(&self) -> usize {
        let mut total = size_of::<Self>();
        total = checked_add_bytes(
            total,
            self.grid.capacity().checked_mul(size_of::<GridCell>()),
        );
        total = checked_add_bytes(
            total,
            self.tendrils
                .capacity()
                .checked_mul(size_of::<ClothoidTendril>()),
        );
        for t in &self.tendrils {
            total = checked_add_bytes(
                total,
                t.points.capacity().checked_mul(size_of::<Vec2>()),
            );
        }
        checked_add_bytes(
            total,
            self.widths.capacity().checked_mul(size_of::<f32>()),
        )
    }

    fn grid_bytes(&self) -> usize {
        self.grid_bytes as usize
    }
}
