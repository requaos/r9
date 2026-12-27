//! Deterministic serif construction-sketch theme: three overlapping
//! guide/compass/ink passes per corner plate, emitted through the common
//! exterior-only tapered-path rasterizer.

use core::f32::consts::{FRAC_PI_2, PI, TAU};

use r9_desktop_config::{OrnamentTheme, Rgba};
use r9_draw::geom::Rectangle;

use super::math::{Rng64, Vec2, sin_cos_f32};
use super::raster::push_tapered_path;
use super::{
    MAX_BEZIER_PATHS_PER_PLATE, MAX_GUIDE_PATHS_PER_PLATE, MAX_PATH_POINTS_PER_STROKE,
    MAX_POINTS_PER_WINDOW, MAX_QUADS_PER_WINDOW, MAX_SERIF_PLATES_PER_WINDOW, OrnamentOverflow,
    OrnamentQuad, ResourceRequest, ThemeContext, ThemeGenerator,
};

const SALT: u64 = 0x5345_5249_4653;
const PROGRESS_RATE_PER_MS: f32 = 0.00014;
const SLAB: f32 = 2.5;
const PLATE_COUNT: usize = 4;
const HAIRLINES_PER_PLATE: usize = 3;
const HAIRLINE_POINTS: usize = 2;
const ARC_STEPS: usize = 20;
const ARC_POINTS: usize = ARC_STEPS + 1;
const BRACKET_STEPS: usize = 18;
const BRACKET_POINTS: usize = BRACKET_STEPS + 1;
const CUP_STEPS: usize = 14;
const CUP_POINTS: usize = CUP_STEPS + 1;
const GUIDE_PATHS_PER_PLATE: usize = HAIRLINES_PER_PLATE + 2 + 2;
const BEZIER_PATHS_PER_PLATE: usize = 2;
const MAX_POINTS_PER_PLATE: usize = HAIRLINES_PER_PLATE * HAIRLINE_POINTS
    + 2 * ARC_POINTS
    + 2 * HAIRLINE_POINTS
    + BRACKET_POINTS
    + CUP_POINTS;
const TOTAL_POINTS_BOUND: usize = PLATE_COUNT * MAX_POINTS_PER_PLATE;
const SCRATCH_BYTES: usize =
    MAX_PATH_POINTS_PER_STROKE * (core::mem::size_of::<Vec2>() + core::mem::size_of::<f32>());
const MAX_GEOMETRY_COORD: i64 = 8_000_000;

const _: () = assert!(PLATE_COUNT <= MAX_SERIF_PLATES_PER_WINDOW);
const _: () = assert!(GUIDE_PATHS_PER_PLATE <= MAX_GUIDE_PATHS_PER_PLATE);
const _: () = assert!(BEZIER_PATHS_PER_PLATE <= MAX_BEZIER_PATHS_PER_PLATE);
const _: () = assert!(ARC_POINTS <= MAX_PATH_POINTS_PER_STROKE);
const _: () = assert!(BRACKET_POINTS <= MAX_PATH_POINTS_PER_STROKE);
const _: () = assert!(CUP_POINTS <= MAX_PATH_POINTS_PER_STROKE);
const _: () = assert!(TOTAL_POINTS_BOUND <= MAX_POINTS_PER_WINDOW);

const GUIDE_GRAPHITE: Rgba = Rgba { r: 0x5A, g: 0x69, b: 0x78, a: 0x78 };
const COMPASS_BLUE: Rgba = Rgba { r: 0x3B, g: 0x66, b: 0x8C, a: 0x88 };
const SERIF_INK: Rgba = Rgba { r: 0x1E, g: 0x22, b: 0x29, a: 0xE8 };

#[derive(Copy, Clone, Debug)]
struct CubicBezier {
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    w_start: f32,
    w_end: f32,
}

impl CubicBezier {
    fn eval(&self, t: f32) -> Vec2 {
        let u = 1.0 - t;
        let tt = t * t;
        let uu = u * u;
        let uuu = uu * u;
        let ttt = tt * t;
        Vec2::new(
            uuu * self.p0.x + 3.0 * uu * t * self.p1.x + 3.0 * u * tt * self.p2.x + ttt * self.p3.x,
            uuu * self.p0.y + 3.0 * uu * t * self.p1.y + 3.0 * u * tt * self.p2.y + ttt * self.p3.y,
        )
    }
}

#[derive(Copy, Clone, Debug)]
struct GuideArc {
    center: Vec2,
    radius: f32,
    start_angle: f32,
    sweep_angle: f32,
}

#[derive(Clone, Debug)]
struct CornerSerifPlate {
    hairlines: [(Vec2, Vec2); HAIRLINES_PER_PLATE],
    fillet_circle: GuideArc,
    quadrant_arc: GuideArc,
    bracket_curve: CubicBezier,
    cupped_terminal: CubicBezier,
}

struct StrokeScratch {
    points: [Vec2; MAX_PATH_POINTS_PER_STROKE],
    widths: [f32; MAX_PATH_POINTS_PER_STROKE],
    len: usize,
}

impl StrokeScratch {
    fn new() -> Self {
        Self {
            points: [Vec2::new(0.0, 0.0); MAX_PATH_POINTS_PER_STROKE],
            widths: [0.0; MAX_PATH_POINTS_PER_STROKE],
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, point: Vec2, width: f32) -> Result<(), OrnamentOverflow> {
        if self.len >= MAX_PATH_POINTS_PER_STROKE || self.len >= self.points.len() {
            return Err(OrnamentOverflow::PointBudget);
        }
        self.points[self.len] = point;
        self.widths[self.len] = width;
        self.len += 1;
        Ok(())
    }
}

#[derive(Debug)]
pub struct SerifSketchTheme {
    outer: Rectangle,
    proj: f32,
    drop: f32,
    radius: f32,
    elapsed_ms: u64,
}

impl SerifSketchTheme {
    fn validate_geometry(ctx: &ThemeContext<'_>) -> Result<Rectangle, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        let outer = ctx.outer.canonical();
        if outer.is_empty() {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        for coord in [outer.min.x, outer.min.y, outer.max.x, outer.max.y] {
            if (coord as i64).abs() > MAX_GEOMETRY_COORD {
                return Err(OrnamentOverflow::InvalidGeometry);
            }
        }
        Ok(outer)
    }

    fn progress(&self) -> f32 {
        ((self.elapsed_ms as f32) * PROGRESS_RATE_PER_MS).clamp(0.0, 1.0)
    }

    fn build_plates(
        outer: Rectangle,
        proj: f32,
        drop: f32,
        radius: f32,
    ) -> [CornerSerifPlate; PLATE_COUNT] {
        let corners = [
            (outer.min.x as f32, outer.min.y as f32, -1.0f32, -1.0f32),
            (outer.max.x as f32, outer.min.y as f32, 1.0f32, -1.0f32),
            (outer.min.x as f32, outer.max.y as f32, -1.0f32, 1.0f32),
            (outer.max.x as f32, outer.max.y as f32, 1.0f32, 1.0f32),
        ];

        corners.map(|(cx, cy, sx, sy)| {
            let in_y = -sy;
            let overshoot = proj + 11.0;

            let h_line = (Vec2::new(cx, cy), Vec2::new(cx + sx * overshoot, cy));
            let v_line = (Vec2::new(cx, cy), Vec2::new(cx, cy + sy * (overshoot * 0.85)));
            let tip_tick = (
                Vec2::new(cx + sx * proj, cy + sy * 5.0),
                Vec2::new(cx + sx * proj, cy + in_y * (SLAB + 6.0)),
            );

            let fillet_center = Vec2::new(cx + sx * radius, cy + in_y * (SLAB + radius));
            let fillet_circle =
                GuideArc { center: fillet_center, radius, start_angle: 0.0, sweep_angle: TAU };

            let start_ang = match (sx > 0.0, sy > 0.0) {
                (false, false) => PI,
                (true, false) => -FRAC_PI_2,
                (false, true) => FRAC_PI_2,
                (true, true) => 0.0,
            };
            let quadrant_arc = GuideArc {
                center: Vec2::new(cx, cy),
                radius: proj * 0.72,
                start_angle: start_ang,
                sweep_angle: FRAC_PI_2,
            };

            let bracket_curve = CubicBezier {
                p0: Vec2::new(cx + sx * 0.5, cy + in_y * drop),
                p1: Vec2::new(cx + sx * 0.8, cy + in_y * (SLAB + radius * 0.45)),
                p2: Vec2::new(cx + sx * (proj * 0.42), cy + in_y * SLAB),
                p3: Vec2::new(cx + sx * proj, cy + in_y * SLAB),
                w_start: 1.1,
                w_end: 1.6,
            };

            let cupped_terminal = CubicBezier {
                p0: Vec2::new(cx, cy + sy * 0.5),
                p1: Vec2::new(cx + sx * (proj * 0.35), cy + sy * 1.4),
                p2: Vec2::new(cx + sx * (proj * 0.72), cy + sy * 1.4),
                p3: Vec2::new(cx + sx * proj, cy + in_y * SLAB),
                w_start: 1.5,
                w_end: 1.2,
            };

            CornerSerifPlate {
                hairlines: [h_line, v_line, tip_tick],
                fillet_circle,
                quadrant_arc,
                bracket_curve,
                cupped_terminal,
            }
        })
    }

    fn push_stroke(
        ctx: &ThemeContext<'_>,
        scratch: &StrokeScratch,
        color: Rgba,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        if scratch.len < 2 {
            return Ok(());
        }
        if scratch.len > MAX_PATH_POINTS_PER_STROKE {
            return Err(OrnamentOverflow::PointBudget);
        }
        push_tapered_path(
            ctx.outer,
            ctx.screen,
            &scratch.points[..scratch.len],
            &scratch.widths[..scratch.len],
            color,
            out,
        )
    }

    fn sample_partial_arc(
        arc: &GuideArc,
        frac: f32,
        width: f32,
        scratch: &mut StrokeScratch,
    ) -> Result<bool, OrnamentOverflow> {
        scratch.clear();
        let max_ang = arc.sweep_angle * frac.clamp(0.0, 1.0);
        if max_ang.abs() < 0.02 {
            return Ok(false);
        }
        if ARC_POINTS > MAX_PATH_POINTS_PER_STROKE {
            return Err(OrnamentOverflow::PointBudget);
        }
        for i in 0..=ARC_STEPS {
            let theta = arc.start_angle + max_ang * ((i as f32) / (ARC_STEPS as f32));
            let (s, c) = sin_cos_f32(theta);
            scratch.push(
                Vec2::new(arc.center.x + arc.radius * c, arc.center.y + arc.radius * s),
                width,
            )?;
        }
        Ok(true)
    }

    fn sample_partial_cubic(
        curve: &CubicBezier,
        t_max: f32,
        steps: usize,
        scratch: &mut StrokeScratch,
    ) -> Result<bool, OrnamentOverflow> {
        scratch.clear();
        if t_max <= 0.001 || steps == 0 {
            return Ok(false);
        }
        let points = steps.checked_add(1).ok_or(OrnamentOverflow::PointBudget)?;
        if points > MAX_PATH_POINTS_PER_STROKE {
            return Err(OrnamentOverflow::PointBudget);
        }
        let clamped = t_max.clamp(0.0, 1.0);
        for i in 0..=steps {
            let u = (i as f32) / (steps as f32);
            let t = u * clamped;
            let point = curve.eval(t);
            let width = curve.w_start + (curve.w_end - curve.w_start) * t;
            scratch.push(point, width)?;
        }
        Ok(true)
    }

    fn emit_inner(
        &self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let outer = Self::validate_geometry(ctx)?;
        if outer != self.outer {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        if out.len() >= MAX_QUADS_PER_WINDOW {
            return Err(OrnamentOverflow::QuadBudget);
        }

        let plates = Self::build_plates(self.outer, self.proj, self.drop, self.radius);
        let plate_count = plates.len();
        if plate_count > MAX_SERIF_PLATES_PER_WINDOW {
            return Err(OrnamentOverflow::CollectionBudget);
        }

        let progress = self.progress();
        let pass1_t = (progress / 0.32).clamp(0.0, 1.0);
        let pass2_t = ((progress - 0.22) / 0.40).clamp(0.0, 1.0);
        let pass3_t = ((progress - 0.52) / 0.48).clamp(0.0, 1.0);

        let guide_paths = HAIRLINES_PER_PLATE + if pass2_t > 0.0 { 4 } else { 0 };
        let bezier_paths = if pass3_t > 0.0 { BEZIER_PATHS_PER_PLATE } else { 0 };
        if guide_paths > MAX_GUIDE_PATHS_PER_PLATE || bezier_paths > MAX_BEZIER_PATHS_PER_PLATE {
            return Err(OrnamentOverflow::CollectionBudget);
        }

        let points_per_plate = HAIRLINES_PER_PLATE
            .checked_mul(HAIRLINE_POINTS)
            .and_then(|v| {
                v.checked_add(if pass2_t > 0.0 { 2 * ARC_POINTS + 2 * HAIRLINE_POINTS } else { 0 })
            })
            .and_then(|v| {
                v.checked_add(if pass3_t > 0.0 { BRACKET_POINTS + CUP_POINTS } else { 0 })
            })
            .ok_or(OrnamentOverflow::PointBudget)?;
        let total_points =
            points_per_plate.checked_mul(plate_count).ok_or(OrnamentOverflow::PointBudget)?;
        if total_points > MAX_POINTS_PER_WINDOW {
            return Err(OrnamentOverflow::PointBudget);
        }

        let mut scratch = StrokeScratch::new();

        for plate in &plates {
            for &(a, b) in &plate.hairlines {
                let tip = a.lerp(b, pass1_t);
                scratch.clear();
                scratch.push(a, 0.8)?;
                scratch.push(tip, 0.6)?;
                Self::push_stroke(ctx, &scratch, GUIDE_GRAPHITE, out)?;
            }

            if pass2_t > 0.0 {
                if Self::sample_partial_arc(&plate.fillet_circle, pass2_t, 0.75, &mut scratch)? {
                    Self::push_stroke(ctx, &scratch, COMPASS_BLUE, out)?;
                }
                if Self::sample_partial_arc(&plate.quadrant_arc, pass2_t, 0.70, &mut scratch)? {
                    Self::push_stroke(ctx, &scratch, GUIDE_GRAPHITE, out)?;
                }
                let c = plate.fillet_circle.center;
                scratch.clear();
                scratch.push(Vec2::new(c.x - 2.5, c.y), 0.7)?;
                scratch.push(Vec2::new(c.x + 2.5, c.y), 0.7)?;
                Self::push_stroke(ctx, &scratch, COMPASS_BLUE, out)?;
                scratch.clear();
                scratch.push(Vec2::new(c.x, c.y - 2.5), 0.7)?;
                scratch.push(Vec2::new(c.x, c.y + 2.5), 0.7)?;
                Self::push_stroke(ctx, &scratch, COMPASS_BLUE, out)?;
            }

            if pass3_t > 0.0 {
                let bracket_u = (pass3_t / 0.65).clamp(0.0, 1.0);
                if Self::sample_partial_cubic(
                    &plate.bracket_curve,
                    bracket_u,
                    BRACKET_STEPS,
                    &mut scratch,
                )? && scratch.len >= 2
                {
                    Self::push_stroke(ctx, &scratch, SERIF_INK, out)?;
                }

                let cup_u = ((pass3_t - 0.35) / 0.65).clamp(0.0, 1.0);
                if cup_u > 0.0
                    && Self::sample_partial_cubic(
                        &plate.cupped_terminal,
                        cup_u,
                        CUP_STEPS,
                        &mut scratch,
                    )?
                    && scratch.len >= 2
                {
                    Self::push_stroke(ctx, &scratch, SERIF_INK, out)?;
                }
            }
        }
        Ok(())
    }
}

impl ThemeGenerator for SerifSketchTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        let _ = Self::validate_geometry(ctx)?;
        Ok(ResourceRequest {
            bytes: core::mem::size_of::<Self>().saturating_add(SCRATCH_BYTES),
            grid_bytes: 0,
        })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        let outer = Self::validate_geometry(ctx)?;
        let mut rng = Rng64::seeded(ctx.id, outer, SALT);
        let proj = 18.0 + rng.next_f32() * 5.0;
        let drop = 20.0 + rng.next_f32() * 6.0;
        let radius = 11.0 + rng.next_f32() * 3.0;
        Ok(Self { outer, proj, drop, radius, elapsed_ms: 0 })
    }

    fn advance(&mut self, dt_ms: u64, _ctx: &ThemeContext<'_>) -> Result<(), OrnamentOverflow> {
        if self.is_mature() {
            return Ok(());
        }
        self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
        Ok(())
    }

    fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let start_len = out.len();
        let result = self.emit_inner(ctx, out);
        if result.is_err() {
            out.truncate(start_len);
        }
        result
    }

    fn is_mature(&self) -> bool {
        self.progress() >= 1.0
    }

    fn allocated_bytes(&self) -> usize {
        0
    }
}
