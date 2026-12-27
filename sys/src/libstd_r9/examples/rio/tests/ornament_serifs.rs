//! Serif construction-sketch theme contract tests: deterministic reference
//! sequences, three-pass thresholds, exterior screen clipping, budgets,
//! seeding, elapsed-time growth, maturity, and geometry rejection.

use core::f32::consts::{FRAC_PI_2, PI, TAU};

use r9_desktop_config::{OrnamentTheme, PillarFade, PillarLedges, Rgba};
use r9_draw::geom::Rectangle;
use rio::ornament::math::{Rng64, Vec2, sin_cos_f32};
use rio::ornament::raster::push_tapered_path;
use rio::ornament::{
    MAX_BEZIER_PATHS_PER_PLATE, MAX_GENERATOR_BYTES_PER_WINDOW, MAX_GUIDE_PATHS_PER_PLATE,
    MAX_PATH_POINTS_PER_STROKE, MAX_POINTS_PER_WINDOW, MAX_QUADS_PER_WINDOW,
    MAX_SERIF_PLATES_PER_WINDOW, OrnamentOverflow, OrnamentQuad, ResourceRequest, SerifSketchTheme,
    ThemeContext, ThemeGenerator,
};

const SALT: u64 = 0x5345_5249_4653;
const RATE: f32 = 0.00014;

const GUIDE_GRAPHITE: Rgba = Rgba { r: 0x5A, g: 0x69, b: 0x78, a: 0x78 };
const COMPASS_BLUE: Rgba = Rgba { r: 0x3B, g: 0x66, b: 0x8C, a: 0x88 };
const SERIF_INK: Rgba = Rgba { r: 0x1E, g: 0x22, b: 0x29, a: 0xE8 };

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn screen() -> Rectangle {
    rect(0, 0, 640, 480)
}

fn owner() -> Rectangle {
    rect(120, 100, 380, 300)
}

fn ctx_with<'a>(
    id: u32,
    outer: Rectangle,
    screen: Rectangle,
    theme: OrnamentTheme,
    ledges: &'a [Rectangle],
) -> ThemeContext<'a> {
    ThemeContext {
        id,
        outer,
        screen,
        theme,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway: false,
        ledges,
    }
}

fn ctx(id: u32, outer: Rectangle, screen: Rectangle) -> ThemeContext<'static> {
    ctx_with(id, outer, screen, OrnamentTheme::Serifs, &[])
}

fn progress_at(elapsed_ms: u64) -> f32 {
    ((elapsed_ms as f32) * RATE).clamp(0.0, 1.0)
}

fn theme_at(id: u32, outer: Rectangle, screen: Rectangle, elapsed_ms: u64) -> SerifSketchTheme {
    let c = ctx(id, outer, screen);
    let mut theme = SerifSketchTheme::new(&c).unwrap();
    theme.advance(elapsed_ms, &c).unwrap();
    theme
}

fn emit_at(id: u32, outer: Rectangle, screen: Rectangle, elapsed_ms: u64) -> Vec<OrnamentQuad> {
    let c = ctx(id, outer, screen);
    let mut theme = theme_at(id, outer, screen, elapsed_ms);
    let mut out = Vec::new();
    theme.emit_quads(&c, &mut out).unwrap();
    out
}

fn assert_quads_valid(quads: &[OrnamentQuad], outer: Rectangle, screen: Rectangle) {
    let outer = outer.canonical();
    let screen = screen.canonical();
    assert!(quads.len() <= MAX_QUADS_PER_WINDOW);
    for (i, quad) in quads.iter().enumerate() {
        assert!(!quad.rect.is_empty(), "quad {i} is empty");
        assert!(
            quad.rect.intersect(outer).is_none(),
            "quad {i} {:?} intersects owner {:?}",
            quad.rect,
            outer
        );
        assert!(
            screen.contains_rect(quad.rect),
            "quad {i} {:?} escapes screen {:?}",
            quad.rect,
            screen
        );
        assert!(
            matches!(quad.color, GUIDE_GRAPHITE | COMPASS_BLUE | SERIF_INK),
            "unexpected quad colour {:?}",
            quad.color
        );
    }
}

#[derive(Copy, Clone)]
struct RefCubic {
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    w_start: f32,
    w_end: f32,
}

impl RefCubic {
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

    fn sample_partial(&self, t_max: f32, steps: usize, pts: &mut Vec<Vec2>, ws: &mut Vec<f32>) {
        pts.clear();
        ws.clear();
        if t_max <= 0.001 || steps == 0 {
            return;
        }
        for i in 0..=steps {
            let u = (i as f32) / (steps as f32);
            let t = u * t_max.clamp(0.0, 1.0);
            pts.push(self.eval(t));
            ws.push(self.w_start + (self.w_end - self.w_start) * t);
        }
    }
}

#[derive(Copy, Clone)]
struct RefArc {
    center: Vec2,
    radius: f32,
    start_angle: f32,
    sweep_angle: f32,
}

#[derive(Clone)]
struct RefPlate {
    hairlines: [(Vec2, Vec2); 3],
    fillet_circle: RefArc,
    quadrant_arc: RefArc,
    bracket_curve: RefCubic,
    cupped_terminal: RefCubic,
}

fn ref_plates(id: u32, outer: Rectangle) -> [RefPlate; 4] {
    let mut rng = Rng64::seeded(id, outer, SALT);
    let proj = 18.0 + rng.next_f32() * 5.0;
    let drop = 20.0 + rng.next_f32() * 6.0;
    let slab = 2.5;
    let radius = 11.0 + rng.next_f32() * 3.0;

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
            Vec2::new(cx + sx * proj, cy + in_y * (slab + 6.0)),
        );
        let fillet_center = Vec2::new(cx + sx * radius, cy + in_y * (slab + radius));
        let fillet_circle =
            RefArc { center: fillet_center, radius, start_angle: 0.0, sweep_angle: TAU };
        let start_ang = match (sx > 0.0, sy > 0.0) {
            (false, false) => PI,
            (true, false) => -FRAC_PI_2,
            (false, true) => FRAC_PI_2,
            (true, true) => 0.0,
        };
        let quadrant_arc = RefArc {
            center: Vec2::new(cx, cy),
            radius: proj * 0.72,
            start_angle: start_ang,
            sweep_angle: FRAC_PI_2,
        };
        let bracket_curve = RefCubic {
            p0: Vec2::new(cx + sx * 0.5, cy + in_y * drop),
            p1: Vec2::new(cx + sx * 0.8, cy + in_y * (slab + radius * 0.45)),
            p2: Vec2::new(cx + sx * (proj * 0.42), cy + in_y * slab),
            p3: Vec2::new(cx + sx * proj, cy + in_y * slab),
            w_start: 1.1,
            w_end: 1.6,
        };
        let cupped_terminal = RefCubic {
            p0: Vec2::new(cx, cy + sy * 0.5),
            p1: Vec2::new(cx + sx * (proj * 0.35), cy + sy * 1.4),
            p2: Vec2::new(cx + sx * (proj * 0.72), cy + sy * 1.4),
            p3: Vec2::new(cx + sx * proj, cy + in_y * slab),
            w_start: 1.5,
            w_end: 1.2,
        };
        RefPlate {
            hairlines: [h_line, v_line, tip_tick],
            fillet_circle,
            quadrant_arc,
            bracket_curve,
            cupped_terminal,
        }
    })
}

#[derive(Clone, Debug, PartialEq)]
struct RefPrimitive {
    points: Vec<Vec2>,
    widths: Vec<f32>,
    color: Rgba,
}

fn ref_arc_primitive(arc: &RefArc, frac: f32, width: f32, color: Rgba) -> Option<RefPrimitive> {
    let steps = 20usize;
    let max_ang = arc.sweep_angle * frac.clamp(0.0, 1.0);
    if max_ang.abs() < 0.02 {
        return None;
    }
    let mut points = Vec::with_capacity(steps + 1);
    let mut widths = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let theta = arc.start_angle + max_ang * ((i as f32) / (steps as f32));
        let (s, c) = sin_cos_f32(theta);
        points.push(Vec2::new(arc.center.x + arc.radius * c, arc.center.y + arc.radius * s));
        widths.push(width);
    }
    Some(RefPrimitive { points, widths, color })
}

fn reference_primitives(id: u32, outer: Rectangle, elapsed_ms: u64) -> Vec<RefPrimitive> {
    let outer = outer.canonical();
    let plates = ref_plates(id, outer);
    let progress = progress_at(elapsed_ms);
    let pass1_t = (progress / 0.32).clamp(0.0, 1.0);
    let pass2_t = ((progress - 0.22) / 0.40).clamp(0.0, 1.0);
    let pass3_t = ((progress - 0.52) / 0.48).clamp(0.0, 1.0);

    let mut prims = Vec::new();
    for plate in &plates {
        for &(a, b) in &plate.hairlines {
            let tip = a.lerp(b, pass1_t);
            prims.push(RefPrimitive {
                points: vec![a, tip],
                widths: vec![0.8, 0.6],
                color: GUIDE_GRAPHITE,
            });
        }
        if pass2_t > 0.0 {
            if let Some(p) = ref_arc_primitive(&plate.fillet_circle, pass2_t, 0.75, COMPASS_BLUE) {
                prims.push(p);
            }
            if let Some(p) = ref_arc_primitive(&plate.quadrant_arc, pass2_t, 0.70, GUIDE_GRAPHITE) {
                prims.push(p);
            }
            let c = plate.fillet_circle.center;
            prims.push(RefPrimitive {
                points: vec![Vec2::new(c.x - 2.5, c.y), Vec2::new(c.x + 2.5, c.y)],
                widths: vec![0.7, 0.7],
                color: COMPASS_BLUE,
            });
            prims.push(RefPrimitive {
                points: vec![Vec2::new(c.x, c.y - 2.5), Vec2::new(c.x, c.y + 2.5)],
                widths: vec![0.7, 0.7],
                color: COMPASS_BLUE,
            });
        }
        if pass3_t > 0.0 {
            let bracket_u = (pass3_t / 0.65).clamp(0.0, 1.0);
            let mut pts = Vec::new();
            let mut ws = Vec::new();
            plate.bracket_curve.sample_partial(bracket_u, 18, &mut pts, &mut ws);
            if pts.len() >= 2 {
                prims.push(RefPrimitive {
                    points: pts.clone(),
                    widths: ws.clone(),
                    color: SERIF_INK,
                });
            }
            let cup_u = ((pass3_t - 0.35) / 0.65).clamp(0.0, 1.0);
            if cup_u > 0.0 {
                plate.cupped_terminal.sample_partial(cup_u, 14, &mut pts, &mut ws);
                if pts.len() >= 2 {
                    prims.push(RefPrimitive { points: pts, widths: ws, color: SERIF_INK });
                }
            }
        }
    }
    prims
}

fn reference_quads(
    id: u32,
    outer: Rectangle,
    screen: Rectangle,
    elapsed_ms: u64,
) -> (Vec<OrnamentQuad>, Vec<RefPrimitive>) {
    let prims = reference_primitives(id, outer, elapsed_ms);
    let mut out = Vec::new();
    for prim in &prims {
        push_tapered_path(outer, screen, &prim.points, &prim.widths, prim.color, &mut out).unwrap();
    }
    (out, prims)
}

#[test]
fn reference_primitive_sequences_match_at_representative_timestamps() {
    let outer = owner();
    let scr = screen();
    // 0: construction guides only (zero-length anchors); 1143/1571: pass 1
    // partial/almost complete; 1572/1715: pass 2 begins; 3715: pass 3 threshold
    // crossed but ink below its sample floor; 4000: bracket ink begins;
    // 4914/5000: cupped terminal threshold; 6429: bracket complete; 7142/7143:
    // maturity boundary; 10000: clamped mature.
    let timestamps = [
        0u64, 800, 1143, 1571, 1572, 1715, 2858, 3715, 4000, 4286, 4914, 5000, 6429, 7142, 7143,
        10000,
    ];

    for &elapsed in &timestamps {
        let c = ctx(7, outer, scr);
        let mut theme = theme_at(7, outer, scr, elapsed);
        let mut actual = Vec::new();
        theme.emit_quads(&c, &mut actual).unwrap();
        // Re-emitting the same logical timestamp is stateless and deterministic.
        let mut again = Vec::new();
        theme.emit_quads(&c, &mut again).unwrap();
        assert_eq!(actual, again, "elapsed {elapsed} not repeatable");

        let (expected, prims) = reference_quads(7, outer, scr, elapsed);
        assert_eq!(actual, expected, "elapsed {elapsed} diverged from reference");
        assert!(!actual.is_empty(), "elapsed {elapsed} emitted no quads");
        assert_quads_valid(&actual, outer, scr);

        let progress = progress_at(elapsed);
        assert_eq!(theme.is_mature(), progress >= 1.0, "maturity at {elapsed}");
        assert_eq!(theme.allocated_bytes(), 0);

        // Pass thresholds and per-primitive budget invariants.
        let guide_paths_per_plate = prims.iter().filter(|p| p.color != SERIF_INK).count();
        let bezier_paths_per_plate = prims.iter().filter(|p| p.color == SERIF_INK).count();
        assert!(guide_paths_per_plate <= 4 * MAX_GUIDE_PATHS_PER_PLATE);
        assert!(bezier_paths_per_plate <= 4 * MAX_BEZIER_PATHS_PER_PLATE);
        for prim in &prims {
            assert_eq!(prim.points.len(), prim.widths.len());
            assert!(prim.points.len() <= MAX_PATH_POINTS_PER_STROKE);
            assert!(prim.widths.iter().all(|w| w.is_finite() && *w >= 0.0));
        }
        let total_points: usize = prims.iter().map(|p| p.points.len()).sum();
        assert!(total_points <= MAX_POINTS_PER_WINDOW);
    }

    // Pass activity gates: colors/primitive counts per plate.
    let counts = |elapsed: u64| {
        let prims = reference_primitives(7, outer, elapsed);
        let graphite = prims.iter().filter(|p| p.color == GUIDE_GRAPHITE).count();
        let blue = prims.iter().filter(|p| p.color == COMPASS_BLUE).count();
        let ink = prims.iter().filter(|p| p.color == SERIF_INK).count();
        (prims.len(), graphite, blue, ink)
    };
    assert_eq!(counts(0), (12, 12, 0, 0));
    assert_eq!(counts(1143), (12, 12, 0, 0));
    assert_eq!(counts(1571), (12, 12, 0, 0));
    assert_eq!(counts(1572), (20, 12, 8, 0));
    assert_eq!(counts(1715), (28, 16, 12, 0));
    assert_eq!(counts(3715), (28, 16, 12, 0));
    assert_eq!(counts(4000), (32, 16, 12, 4));
    assert_eq!(counts(4914), (32, 16, 12, 4));
    assert_eq!(counts(5000), (36, 16, 12, 8));
    assert_eq!(counts(7143), (36, 16, 12, 8));
    assert_eq!(counts(10000), (36, 16, 12, 8));

    // Color gates in actual output.
    let colors = |elapsed: u64| {
        let quads = emit_at(7, outer, scr, elapsed);
        let has = |c: Rgba| quads.iter().any(|q| q.color == c);
        (has(COMPASS_BLUE), has(SERIF_INK))
    };
    assert_eq!(colors(1143), (false, false));
    assert_eq!(colors(1571), (false, false));
    assert_eq!(colors(1572), (true, false));
    assert_eq!(colors(3715), (true, false));
    assert_eq!(colors(4000), (true, true));
    assert_eq!(colors(7143), (true, true));
}

#[test]
fn exterior_clipping_and_no_interior_pixels_for_windows_and_edges() {
    let windows = [
        (1u32, owner(), screen()),
        (2, rect(0, 0, 200, 150), screen()),
        (3, rect(440, 330, 640, 480), screen()),
        (4, rect(200, 150, 206, 154), screen()),
        (5, rect(-40, 50, 100, 200), screen()),
        (6, rect(-20, -10, 300, 250), rect(-100, -80, 540, 400)),
        (7, rect(0, 0, 640, 480), screen()),
    ];
    let elapsed = [0u64, 1715, 5000, 7143];

    for &(id, outer, scr) in &windows {
        for &ms in &elapsed {
            let quads = emit_at(id, outer, scr, ms);
            assert_quads_valid(&quads, outer, scr);
            let o = outer.canonical();
            let w = (scr.max.x - scr.min.x) as usize;
            let h = (scr.max.y - scr.min.y) as usize;
            let mut pixels = vec![false; w * h];
            for quad in &quads {
                for y in quad.rect.min.y..quad.rect.max.y {
                    for x in quad.rect.min.x..quad.rect.max.x {
                        let inside_owner =
                            x >= o.min.x && x < o.max.x && y >= o.min.y && y < o.max.y;
                        assert!(!inside_owner, "interior pixel ({x},{y}) at id {id} ms {ms}");
                        let idx = (y - scr.min.y) as usize * w + (x - scr.min.x) as usize;
                        pixels[idx] = true;
                    }
                }
            }
            for y in scr.min.y..scr.max.y {
                for x in scr.min.x..scr.max.x {
                    let idx = (y - scr.min.y) as usize * w + (x - scr.min.x) as usize;
                    if pixels[idx] {
                        let inside_owner =
                            x >= o.min.x && x < o.max.x && y >= o.min.y && y < o.max.y;
                        assert!(!inside_owner, "interior painted pixel ({x},{y})");
                    }
                }
            }
        }
    }

    // Owner covering the whole screen has no exterior area: safe empty output.
    let cover = emit_at(9, screen(), screen(), 7143);
    assert!(cover.is_empty());
    // Fully off-screen owner is clipped to nothing without errors.
    let off = emit_at(10, owner(), rect(0, 0, 100, 80), 7143);
    assert!(off.is_empty());
}

#[test]
fn mature_typical_window_is_comfortably_within_quad_budget() {
    let quads = emit_at(7, owner(), screen(), 7143);
    let (expected, prims) = reference_quads(7, owner(), screen(), 7143);
    assert_eq!(quads, expected);
    assert_quads_valid(&quads, owner(), screen());
    assert!(
        quads.len() <= 512,
        "typical mature quad count {} exceeds 512 (budget {})",
        quads.len(),
        MAX_QUADS_PER_WINDOW
    );
    // 4 plates x (3 hairlines + 2 arcs + 2 pin crosshairs + 2 ink beziers).
    assert_eq!(prims.len(), 36);
    let max_points: usize = 4 * (3 * 2 + 2 * 21 + 2 * 2 + 19 + 15);
    assert_eq!(max_points, 344);
    assert!(max_points <= MAX_POINTS_PER_WINDOW);
    const { assert!(21 <= MAX_PATH_POINTS_PER_STROKE) };
}

#[test]
fn elapsed_time_growth_is_dt_independent_saturating_and_mature_stable() {
    let outer = owner();
    let scr = screen();
    let c = ctx(11, outer, scr);

    // Construction starts at elapsed 0 without artificial growth: pass-1
    // anchor marks only, identical to a freshly constructed theme at t=0.
    let mut fresh = SerifSketchTheme::new(&c).unwrap();
    assert!(!fresh.is_mature());
    let mut at_zero = Vec::new();
    fresh.emit_quads(&c, &mut at_zero).unwrap();
    assert_eq!(at_zero, emit_at(11, outer, scr, 0));
    assert!(!at_zero.is_empty());

    // One 1000ms step equals the nominal progress rate, not an extra tick.
    let mut stepped = SerifSketchTheme::new(&c).unwrap();
    stepped.advance(1000, &c).unwrap();
    let mut q_stepped = Vec::new();
    stepped.emit_quads(&c, &mut q_stepped).unwrap();
    assert_eq!(q_stepped, emit_at(11, outer, scr, 1000));
    assert_ne!(q_stepped, emit_at(11, outer, scr, 2000));
    assert!(!stepped.is_mature());

    // Same total elapsed via different dt partitions gives identical quads.
    let mut one_shot = theme_at(11, outer, scr, 5000);
    let mut chunked = SerifSketchTheme::new(&c).unwrap();
    for dt in [1u64, 124, 1000, 2000, 1875] {
        chunked.advance(dt, &c).unwrap();
    }
    let mut zero = SerifSketchTheme::new(&c).unwrap();
    for _ in 0..5 {
        zero.advance(1000, &c).unwrap();
    }
    let mut ref_theme = theme_at(11, outer, scr, 5000);
    let mut q_one = Vec::new();
    let mut q_chunk = Vec::new();
    let mut q_zero = Vec::new();
    let mut q_ref = Vec::new();
    one_shot.emit_quads(&c, &mut q_one).unwrap();
    chunked.emit_quads(&c, &mut q_chunk).unwrap();
    zero.emit_quads(&c, &mut q_zero).unwrap();
    ref_theme.emit_quads(&c, &mut q_ref).unwrap();
    assert_eq!(q_one, q_ref);
    assert_eq!(q_chunk, q_ref);
    assert_eq!(q_zero, q_ref);

    // Exact maturity boundary at elapsed 7142/7143 ms.
    let mut before = theme_at(11, outer, scr, 7142);
    let mut at = theme_at(11, outer, scr, 7143);
    assert!(!before.is_mature());
    assert!(at.is_mature());
    let mut q_before = Vec::new();
    let mut q_mature = Vec::new();
    before.emit_quads(&c, &mut q_before).unwrap();
    at.emit_quads(&c, &mut q_mature).unwrap();
    assert_eq!(q_mature, emit_at(11, outer, scr, 10000));
    assert_ne!(emit_at(11, outer, scr, 6429), q_mature);

    // Advance after maturity is a no-op; saturating elapsed stays clamped.
    at.advance(u64::MAX, &c).unwrap();
    let mut q_after = Vec::new();
    at.emit_quads(&c, &mut q_after).unwrap();
    assert!(at.is_mature());
    assert_eq!(q_after, q_mature);

    let mut huge = SerifSketchTheme::new(&c).unwrap();
    huge.advance(u64::MAX, &c).unwrap();
    huge.advance(1, &c).unwrap();
    assert!(huge.is_mature());
    let mut q_huge = Vec::new();
    huge.emit_quads(&c, &mut q_huge).unwrap();
    assert_eq!(q_huge, q_mature);
}

#[test]
fn seeded_geometry_depends_on_id_and_canonical_rect() {
    let a = emit_at(7, owner(), screen(), 5000);
    assert!(!a.is_empty());
    assert_eq!(a, emit_at(7, owner(), screen(), 5000));
    // Different window id re-seeds proj/drop/radius geometry.
    let other_id = emit_at(8, owner(), screen(), 5000);
    assert_ne!(a, other_id);
    assert_quads_valid(&other_id, owner(), screen());
    // Different rectangle shifts corners and re-seeds geometry.
    let other_rect = emit_at(7, rect(130, 110, 390, 310), screen(), 5000);
    assert_ne!(a, other_rect);
    assert_quads_valid(&other_rect, rect(130, 110, 390, 310), screen());
    // Context rectangles are canonicalized before seeding and plate building.
    assert_eq!(a, emit_at(7, rect(380, 300, 120, 100), screen(), 5000));
    assert_eq!(a, emit_at(7, rect(120, 300, 380, 100), screen(), 5000));
}

#[test]
fn resource_request_is_static_bounded_and_covers_generator_and_scratch() {
    let c = ctx(7, owner(), screen());
    let req = SerifSketchTheme::resource_request(&c).unwrap();
    assert_eq!(req, ResourceRequest { bytes: req.bytes, grid_bytes: 0 });
    assert_eq!(req.grid_bytes, 0);
    assert!(req.bytes >= core::mem::size_of::<SerifSketchTheme>());
    assert!(req.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);

    let theme = SerifSketchTheme::new(&c).unwrap();
    assert!(theme.allocated_bytes() <= req.bytes);
    assert_eq!(theme.grid_bytes(), 0);

    // The request is static (stack scratch + fixed plates), not area-derived.
    let huge_screen = rect(0, 0, 4000, 4000);
    let huge = rect(100, 100, 3600, 3600);
    let huge_req = SerifSketchTheme::resource_request(&ctx(7, huge, huge_screen)).unwrap();
    assert_eq!(huge_req, req);
    assert_eq!(huge_req.grid_bytes, 0);

    // Static path/plate/point caps hold for the reference geometry.
    let plates = 4usize;
    assert!(plates <= MAX_SERIF_PLATES_PER_WINDOW);
    let guide_paths_per_plate = 3 + 2 + 2;
    assert!(guide_paths_per_plate <= MAX_GUIDE_PATHS_PER_PLATE);
    let bezier_paths_per_plate = 2;
    assert!(bezier_paths_per_plate <= MAX_BEZIER_PATHS_PER_PLATE);
    let max_stroke_points = 21usize;
    assert!(max_stroke_points <= MAX_PATH_POINTS_PER_STROKE);
    let max_points = plates * (3 * 2 + 2 * 21 + 2 * 2 + 19 + 15);
    assert!(max_points <= MAX_POINTS_PER_WINDOW);
}

#[test]
fn rejects_invalid_degenerate_oversized_geometry_and_context_mismatch() {
    let bad_outer = [
        rect(50, 50, 50, 50),
        rect(10, 10, 10, 30),
        rect(10, 10, 30, 10),
        rect(i32::MAX - 10, 0, i32::MAX, 100),
        rect(-9_000_000, 0, -8_000_001, 100),
        rect(0, i32::MIN, 100, i32::MIN + 50),
    ];
    for outer in bad_outer {
        let c = ctx(7, outer, screen());
        assert_eq!(
            SerifSketchTheme::resource_request(&c).unwrap_err(),
            OrnamentOverflow::InvalidGeometry
        );
        assert_eq!(SerifSketchTheme::new(&c).unwrap_err(), OrnamentOverflow::InvalidGeometry);
    }

    let by_label = ctx_with(7, owner(), screen(), OrnamentTheme::ByLabel, &[]);
    assert_eq!(
        SerifSketchTheme::resource_request(&by_label).unwrap_err(),
        OrnamentOverflow::InvalidGeometry
    );
    assert_eq!(SerifSketchTheme::new(&by_label).unwrap_err(), OrnamentOverflow::InvalidGeometry);

    // Empty screen is valid clipping input and yields no quads without error.
    let empty_screen = rect(0, 0, 0, 0);
    let c = ctx(7, owner(), empty_screen);
    assert!(SerifSketchTheme::resource_request(&c).is_ok());
    let mut theme = SerifSketchTheme::new(&c).unwrap();
    theme.advance(7143, &c).unwrap();
    let mut out = Vec::new();
    theme.emit_quads(&c, &mut out).unwrap();
    assert!(out.is_empty());

    // Emitting with a mismatched outer rectangle is rejected atomically.
    let c = ctx(7, owner(), screen());
    let mut theme = SerifSketchTheme::new(&c).unwrap();
    theme.advance(7143, &c).unwrap();
    let moved = ctx(7, rect(130, 110, 390, 310), screen());
    let mut out = vec![OrnamentQuad { rect: rect(1, 2, 3, 4), color: GUIDE_GRAPHITE }];
    let before = out.clone();
    assert_eq!(theme.emit_quads(&moved, &mut out).unwrap_err(), OrnamentOverflow::InvalidGeometry);
    assert_eq!(out, before);

    // Extreme but bounded coordinates stay finite and exterior-clipped.
    let tiny_screen = rect(7_990_000, 7_990_000, 8_000_000, 8_000_000);
    let edge_outer = rect(7_999_000, 7_999_000, 7_999_100, 7_999_100);
    let c = ctx(9, edge_outer, tiny_screen);
    assert!(SerifSketchTheme::resource_request(&c).is_ok());
    let mut theme = SerifSketchTheme::new(&c).unwrap();
    theme.advance(7143, &c).unwrap();
    let mut out = Vec::new();
    theme.emit_quads(&c, &mut out).unwrap();
    assert!(!out.is_empty());
    assert_quads_valid(&out, edge_outer, tiny_screen);
}

#[test]
fn quad_budget_overflow_is_rejected_atomically_without_truncation() {
    let outer = owner();
    let scr = screen();
    let c = ctx(7, outer, scr);
    let mut theme = theme_at(7, outer, scr, 7143);
    let filler = OrnamentQuad { rect: rect(0, 0, 1, 1), color: GUIDE_GRAPHITE };

    // Existing full output budget is checked before emission.
    let full = vec![filler.clone(); MAX_QUADS_PER_WINDOW];
    let mut out = full.clone();
    assert_eq!(theme.emit_quads(&c, &mut out).unwrap_err(), OrnamentOverflow::QuadBudget);
    assert_eq!(out, full);

    // Overflow midway through the strokes rolls back every theme quad,
    // preserving the caller's prefix exactly.
    let nearly = vec![filler.clone(); MAX_QUADS_PER_WINDOW - 2];
    let mut out = nearly.clone();
    assert_eq!(theme.emit_quads(&c, &mut out).unwrap_err(), OrnamentOverflow::QuadBudget);
    assert_eq!(out, nearly);

    // A small prefix is preserved and the theme output fits after it.
    let mut out = Vec::new();
    theme.emit_quads(&c, &mut out).unwrap();
    let emitted = out;
    assert!(!emitted.is_empty());
    assert!(emitted.len() <= MAX_QUADS_PER_WINDOW);
    let mut prefixed = vec![filler.clone(); 3];
    theme.emit_quads(&c, &mut prefixed).unwrap();
    assert_eq!(&prefixed[..3], &[filler.clone(), filler.clone(), filler][..]);
    assert_eq!(&prefixed[3..], &emitted[..]);
    assert!(prefixed.len() <= MAX_QUADS_PER_WINDOW);
}
